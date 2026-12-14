// Copyright 2023 System76 <info@system76.com>
// Copyright 2019 Héctor Ramón, Iced contributors
// SPDX-License-Identifier: MPL-2.0 AND MIT

mod appearance;

// lume: GNOME popover rows: highlights 6 px in from the edge, radius 8.
pub const LUME_ITEM_INSET: f32 = 6.0;
/// lume: the popover's arrow (GNOME's tail): its height, its base width,
/// and the gap it bridges between the button and the list.
const LUME_ARROW_H: f32 = 12.0;
const LUME_ARROW_W: f32 = 20.0;
/// 2 px of air between the button and the arrow's tip, then the arrow.
pub const LUME_ARROW_GAP: f32 = 2.0 + LUME_ARROW_H;
/// lume: the options' icons in the list.
const LUME_ROW_ICON: f32 = 16.0;

/// The arrow outline (border color) and its fill (card color), pointing up;
/// both 20 x 13 (SettingsSelect's beak: pointier than 45 degrees, a slightly
/// rounded tip), its base 1 px over the list's border line to cover it. The
/// fill is the outline moved 1.7 px down, 1 px in from both slopes.
fn lume_arrow_handles() -> &'static (svg::Handle, svg::Handle) {
    static HANDLES: std::sync::OnceLock<(svg::Handle, svg::Handle)> = std::sync::OnceLock::new();
    HANDLES.get_or_init(|| {
        (
            svg::Handle::from_memory(
                &br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="13" viewBox="0 0 20 13"><path d="M0 13 L8.4 1.4 Q10 -0.6 11.6 1.4 L20 13 Z" fill="#000"/></svg>"##[..],
            ),
            svg::Handle::from_memory(
                &br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="13" viewBox="0 0 20 13"><path d="M1.23 13 L8.4 3.1 Q10 1.1 11.6 3.1 L18.77 13 Z" fill="#000"/></svg>"##[..],
            ),
        )
    })
}
const LUME_ITEM_RADIUS: f32 = 8.0;

/// lume: the selected option's check, as the app draws it (a symbolic svg
/// tinted with the row's text color, and its size); libcosmic's own
/// object-select when the app gives none.
static LUME_CHECK: std::sync::OnceLock<(svg::Handle, f32)> = std::sync::OnceLock::new();

/// lume: sets the check every dropdown list draws by its selected option,
/// once, at startup.
pub fn lume_set_check(handle: svg::Handle, size: f32) {
    let _ = LUME_CHECK.set((handle, size));
}
use std::borrow::Cow;
use std::sync::{Arc, Mutex};

pub use appearance::{Appearance, StyleSheet};

use crate::widget::{Container, RcWrapper, icon};
use iced_core::event::Event;
use iced_core::layout::{self, Layout};
use iced_core::text::{self, Text};
use iced_core::widget::Tree;
use iced_core::{
    Border, Clipboard, Element, Length, Padding, Pixels, Point, Rectangle, Renderer, Shadow, Shell,
    Size, Vector, Widget, alignment, mouse, overlay, renderer, svg, touch,
};
use iced_widget::scrollable::Scrollable;

/// A list of selectable options.
#[must_use]
pub struct Menu<'a, S, Message>
where
    S: AsRef<str>,
    [S]: std::borrow::ToOwned,
{
    state: State,
    options: Cow<'a, [S]>,
    icons: Cow<'a, [icon::Handle]>,
    hovered_option: Arc<Mutex<Option<usize>>>,
    selected_option: Option<usize>,
    on_selected: Box<dyn FnMut(usize) -> Message + 'a>,
    close_on_selected: Option<Message>,
    on_option_hovered: Option<&'a dyn Fn(usize) -> Message>,
    width: f32,
    padding: Padding,
    text_size: Option<f32>,
    text_line_height: text::LineHeight,
    style: (),
    lume_ink: Option<iced::Color>,
}

impl<'a, S: AsRef<str>, Message: 'a + std::clone::Clone> Menu<'a, S, Message>
where
    [S]: std::borrow::ToOwned,
{
    /// Creates a new [`Menu`] with the given [`State`], a list of options, and
    /// the message to produced when an option is selected.
    pub fn new(
        state: State,
        options: Cow<'a, [S]>,
        icons: Cow<'a, [icon::Handle]>,
        hovered_option: Arc<Mutex<Option<usize>>>,
        selected_option: Option<usize>,
        on_selected: impl FnMut(usize) -> Message + 'a,
        on_option_hovered: Option<&'a dyn Fn(usize) -> Message>,
        close_on_selected: Option<Message>,
    ) -> Self {
        Menu {
            state,
            options,
            icons,
            hovered_option,
            selected_option,
            on_selected: Box::new(on_selected),
            on_option_hovered,
            width: 0.0,
            padding: Padding::ZERO,
            text_size: None,
            text_line_height: text::LineHeight::default(),
            style: Default::default(),
            close_on_selected,
            lume_ink: None,
        }
    }

    /// Sets the width of the [`Menu`].
    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// Sets the [`Padding`] of the [`Menu`].
    pub fn padding<P: Into<Padding>>(mut self, padding: P) -> Self {
        self.padding = padding.into();
        self
    }

    /// Sets the text size of the [`Menu`].
    pub fn text_size(mut self, text_size: impl Into<Pixels>) -> Self {
        self.text_size = Some(text_size.into().0);
        self
    }

    /// lume: the rows' and the check's ink, instead of the theme's.
    pub fn lume_ink(mut self, ink: Option<iced::Color>) -> Self {
        self.lume_ink = ink;
        self
    }

    /// Sets the text [`LineHeight`] of the [`Menu`].
    pub fn text_line_height(mut self, line_height: impl Into<text::LineHeight>) -> Self {
        self.text_line_height = line_height.into();
        self
    }

    /// Turns the [`Menu`] into an overlay [`Element`] at the given target
    /// position.
    ///
    /// The `target_height` will be used to display the menu either on top
    /// of the target or under it, depending on the screen position and the
    /// dimensions of the [`Menu`].
    #[must_use]
    pub fn overlay(
        self,
        position: Point,
        target_height: f32,
    ) -> overlay::Element<'a, Message, crate::Theme, crate::Renderer> {
        overlay::Element::new(Box::new(Overlay::new(self, target_height, position)))
    }

    /// Turns the [`Menu`] into a popup [`Element`] at the given target
    /// position.
    ///
    /// The `target_height` will be used to display the menu either on top
    /// of the target or under it, depending on the screen position and the
    /// dimensions of the [`Menu`].
    #[must_use]
    pub fn popup(self, position: Point, target_height: f32) -> crate::Element<'a, Message> {
        Overlay::new(self, target_height, position).into()
    }
}

/// The local state of a [`Menu`].
#[must_use]
#[derive(Debug, Clone)]
pub struct State {
    pub(crate) tree: RcWrapper<Tree>,
}

impl State {
    /// Creates a new [`State`] for a [`Menu`].
    pub fn new() -> Self {
        Self {
            tree: RcWrapper::new(Tree::empty()),
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

struct Overlay<'a, Message> {
    state: RcWrapper<Tree>,
    container: Container<'a, Message, crate::Theme, crate::Renderer>,
    width: f32,
    target_height: f32,
    style: (),
    position: Point,
    /// lume: the x the arrow points at (the button's center).
    anchor_x: f32,
}

/// lume: the list never grows past this, and keeps this far from the
/// window's edges, so its border always shows.
const LUME_MAX_HEIGHT: f32 = 360.0;
const LUME_EDGE_MARGIN: f32 = 8.0;

impl<'a, Message: Clone + 'a> Overlay<'a, Message> {
    pub fn new<S: AsRef<str>>(
        menu: Menu<'a, S, Message>,
        target_height: f32,
        position: Point,
    ) -> Self
    where
        [S]: ToOwned,
    {
        let Menu {
            state,
            options,
            icons,
            hovered_option,
            selected_option,
            on_selected,
            on_option_hovered,
            width,
            padding,
            text_size,
            text_line_height,
            style,
            close_on_selected,
            lume_ink,
        } = menu;

        let mut container = Container::new(Scrollable::new(
            Container::new(List {
                options,
                icons,
                hovered_option,
                selected_option,
                on_selected,
                close_on_selected,
                on_option_hovered,
                text_size,
                text_line_height,
                padding,
                lume_ink,
            })
            // lume: 6 px of air above and below the rows; the highlights
            // keep their own 6 px inset on the sides.
            .padding(Padding { top: 6.0, bottom: 6.0, left: 0.0, right: 0.0 }),
        )
        // lume: no scrollbar, as GNOME's dropdown lists (the wheel scrolls,
        // as lumeos's FastWheel).
        .direction(iced_widget::scrollable::Direction::Vertical(
            iced_widget::scrollable::Scrollbar::hidden(),
        ))
        .lume_fast_wheel(true)
        .class(crate::style::iced::Scrollable::Minimal))
        .class(crate::style::Container::Dropdown);

        state
            .tree
            .with_data_mut(|tree| tree.diff(&mut container as &mut dyn Widget<_, _, _>));

        Self {
            state: state.tree,
            container,
            width,
            target_height,
            style,
            anchor_x: position.x + width / 2.0,
            position,
        }
    }

    fn _layout(&mut self, renderer: &crate::Renderer, bounds: Size) -> layout::Node {
        // lume: below the button unless it barely fits there and there is
        // more room above; at most LUME_MAX_HEIGHT tall, LUME_EDGE_MARGIN
        // clear of the window's edges, and kept inside them sideways.
        let space_below = bounds.height - (self.position.y + self.target_height) - LUME_EDGE_MARGIN;
        let space_above = self.position.y - LUME_ARROW_GAP - LUME_EDGE_MARGIN;
        let below = space_below >= 200.0 || space_below >= space_above;
        let max_height = if below { space_below } else { space_above }.clamp(0.0, LUME_MAX_HEIGHT);

        let limits = layout::Limits::new(Size::ZERO, Size::new(self.width, max_height)).width(self.width);

        let node = self
            .state
            .with_data_mut(|tree| self.container.layout(tree, renderer, &limits));

        let node_size = node.size();
        let x = self
            .position
            .x
            .min(bounds.width - LUME_EDGE_MARGIN - node_size.width)
            .max(LUME_EDGE_MARGIN);
        node.move_to(if below {
            Point::new(x, self.position.y + self.target_height)
        } else {
            Point::new(x, self.position.y - node_size.height - LUME_ARROW_GAP)
        })
    }

    fn _update(
        &mut self,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &crate::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) {
        let bounds = layout.bounds();

        self.state.with_data_mut(|tree| {
            self.container.update(
                tree, event, layout, cursor, renderer, clipboard, shell, &bounds,
            )
        })
    }

    fn _mouse_interaction(
        &self,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &crate::Renderer,
    ) -> mouse::Interaction {
        self.state.with_data(|tree| {
            self.container
                .mouse_interaction(tree, layout, cursor, viewport, renderer)
        })
    }

    fn _draw(
        &self,
        renderer: &mut crate::Renderer,
        theme: &crate::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        let appearance = theme.appearance(&self.style);
        let bounds = layout.bounds();

        renderer.fill_quad(
            renderer::Quad {
                bounds,
                border: Border {
                    width: appearance.border_width,
                    color: appearance.border_color,
                    radius: appearance.border_radius,
                },
                // lume: the soft shadow of a GNOME popover.
                shadow: Shadow {
                    color: iced::Color::from_rgba(0.0, 0.0, 0.0, 0.18),
                    offset: iced::Vector::new(0.0, 2.0),
                    blur_radius: 12.0,
                },
                snap: true,
            },
            appearance.background,
        );

        // lume: the arrow, on the edge that faces the button, at its center.
        if let iced_core::Background::Color(fill) = appearance.background {
            let below = bounds.y >= self.position.y;
            let (outline, inner) = lume_arrow_handles();
            // At the button's center, but never past the rounded corners.
            let inset = appearance.border_radius.top_left.max(appearance.border_radius.bottom_left) + 4.0;
            let center = self.anchor_x.clamp(
                bounds.x + inset + LUME_ARROW_W / 2.0,
                (bounds.x + bounds.width - inset - LUME_ARROW_W / 2.0).max(bounds.x + inset + LUME_ARROW_W / 2.0),
            );
            let x = (center - LUME_ARROW_W / 2.0).round();
            // The outline is the border as it shows over the card: the
            // border's color laid on the fill, opaque, so it matches the
            // list's edge instead of mixing with what is behind.
            let b = appearance.border_color;
            let edge = iced::Color {
                r: fill.r + (b.r - fill.r) * b.a,
                g: fill.g + (b.g - fill.g) * b.a,
                b: fill.b + (b.b - fill.b) * b.a,
                a: fill.a,
            };
            let arrow = if below {
                Rectangle { x, y: bounds.y - LUME_ARROW_H, width: LUME_ARROW_W, height: LUME_ARROW_H + 1.0 }
            } else {
                Rectangle { x, y: bounds.y + bounds.height - 1.0, width: LUME_ARROW_W, height: LUME_ARROW_H + 1.0 }
            };
            let rotation = if below { 0.0 } else { std::f32::consts::PI };
            let clip = arrow.expand(1.0);
            svg::Renderer::draw_svg(
                renderer,
                svg::Svg::new(outline.clone()).color(edge).rotation(rotation),
                arrow,
                clip,
            );
            svg::Renderer::draw_svg(renderer, svg::Svg::new(inner.clone()).color(fill).rotation(rotation), arrow, clip);
        }

        self.state.with_data(|tree| {
            self.container
                .draw(tree, renderer, theme, style, layout, cursor, &bounds)
        })
    }
}

impl<'a, Message: Clone + 'a> iced_core::Overlay<Message, crate::Theme, crate::Renderer>
    for Overlay<'a, Message>
{
    fn layout(&mut self, renderer: &crate::Renderer, bounds: Size) -> layout::Node {
        self._layout(renderer, bounds)
    }

    fn update(
        &mut self,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &crate::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) {
        self._update(event, layout, cursor, renderer, clipboard, shell)
    }

    fn mouse_interaction(
        &self,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &crate::Renderer,
    ) -> mouse::Interaction {
        self._mouse_interaction(layout, cursor, &layout.bounds(), renderer)
    }

    fn draw(
        &self,
        renderer: &mut crate::Renderer,
        theme: &crate::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        self._draw(renderer, theme, style, layout, cursor);
    }
}

impl<'a, Message: Clone + 'a> crate::widget::Widget<Message, crate::Theme, crate::Renderer>
    for Overlay<'a, Message>
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.width), Length::Shrink)
    }

    fn layout(
        &mut self,
        _tree: &mut iced_core::widget::Tree,
        renderer: &crate::Renderer,
        limits: &iced::Limits,
    ) -> layout::Node {
        let limits = limits.width(self.width);

        self.state
            .with_data_mut(|tree| self.container.layout(tree, renderer, &limits))
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &crate::Renderer,
    ) -> mouse::Interaction {
        self._mouse_interaction(layout, cursor, viewport, renderer)
    }

    fn update(
        &mut self,
        _tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &crate::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        self._update(event, layout, cursor, renderer, clipboard, shell)
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut crate::Renderer,
        theme: &crate::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        self._draw(renderer, theme, style, layout, cursor);
    }
}

impl<'a, Message: Clone + 'a> From<Overlay<'a, Message>> for crate::Element<'a, Message> {
    fn from(widget: Overlay<'a, Message>) -> Self {
        Element::new(widget)
    }
}

struct List<'a, S: AsRef<str>, Message>
where
    [S]: std::borrow::ToOwned,
{
    options: Cow<'a, [S]>,
    icons: Cow<'a, [icon::Handle]>,
    hovered_option: Arc<Mutex<Option<usize>>>,
    selected_option: Option<usize>,
    on_selected: Box<dyn FnMut(usize) -> Message + 'a>,
    close_on_selected: Option<Message>,
    on_option_hovered: Option<&'a dyn Fn(usize) -> Message>,
    padding: Padding,
    text_size: Option<f32>,
    text_line_height: text::LineHeight,
    lume_ink: Option<iced::Color>,
}

impl<S: AsRef<str>, Message> Widget<Message, crate::Theme, crate::Renderer> for List<'_, S, Message>
where
    [S]: std::borrow::ToOwned,
    Message: Clone,
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        renderer: &crate::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        use std::f32;

        let limits = limits.width(Length::Fill).height(Length::Shrink);
        let text_size = self
            .text_size
            .unwrap_or_else(|| text::Renderer::default_size(renderer).0);

        let text_line_height = self.text_line_height.to_absolute(Pixels(text_size));

        let size = {
            let intrinsic = Size::new(
                0.0,
                (f32::from(text_line_height) + self.padding.y()) * self.options.len() as f32,
            );

            limits.resolve(Length::Fill, Length::Shrink, intrinsic)
        };

        layout::Node::new(size)
    }

    fn update(
        &mut self,
        _state: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &crate::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let hovered_guard = self.hovered_option.lock().unwrap();
                if cursor.is_over(layout.bounds())
                    && let Some(index) = *hovered_guard
                {
                    shell.publish((self.on_selected)(index));
                    if let Some(close_on_selected) = self.close_on_selected.as_ref() {
                        shell.publish(close_on_selected.clone());
                    }
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(cursor_position) = cursor.position_in(layout.bounds()) {
                    let text_size = self
                        .text_size
                        .unwrap_or_else(|| text::Renderer::default_size(renderer).0);

                    let option_height =
                        f32::from(self.text_line_height.to_absolute(Pixels(text_size)))
                            + self.padding.y();

                    let new_hovered_option = (cursor_position.y / option_height) as usize;
                    let mut hovered_guard = self.hovered_option.lock().unwrap();

                    if *hovered_guard != Some(new_hovered_option) {
                        shell.request_redraw();

                        if let Some(on_option_hovered) = self.on_option_hovered {
                            shell.publish(on_option_hovered(new_hovered_option));
                        }
                    }

                    *hovered_guard = Some(new_hovered_option);
                } else {
                    let mut hovered_guard = self.hovered_option.lock().unwrap();

                    if hovered_guard.is_some() {
                        *hovered_guard = None;
                        shell.request_redraw();
                    }
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                let mut hovered_guard = self.hovered_option.lock().unwrap();

                if hovered_guard.is_some() {
                    *hovered_guard = None;
                    shell.request_redraw();
                }
            }
            Event::Touch(touch::Event::FingerPressed { .. }) => {
                if let Some(cursor_position) = cursor.position_in(layout.bounds()) {
                    let text_size = self
                        .text_size
                        .unwrap_or_else(|| text::Renderer::default_size(renderer).0);

                    let option_height =
                        f32::from(self.text_line_height.to_absolute(Pixels(text_size)))
                            + self.padding.y();
                    let mut hovered_guard = self.hovered_option.lock().unwrap();

                    *hovered_guard = Some((cursor_position.y / option_height) as usize);

                    if let Some(index) = *hovered_guard {
                        shell.publish((self.on_selected)(index));
                        if let Some(close_on_selected) = self.close_on_selected.as_ref() {
                            shell.publish(close_on_selected.clone());
                        }
                        shell.capture_event();
                    }
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _state: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &crate::Renderer,
    ) -> mouse::Interaction {
        let is_mouse_over = cursor.is_over(layout.bounds());

        if is_mouse_over {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        _state: &Tree,
        renderer: &mut crate::Renderer,
        theme: &crate::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let mut appearance = theme.appearance(&());
        if let Some(ink) = self.lume_ink {
            appearance.text_color = ink;
            appearance.hovered_text_color = ink;
            appearance.selected_text_color = ink;
        }
        let bounds = layout.bounds();

        let text_size = self
            .text_size
            .unwrap_or_else(|| text::Renderer::default_size(renderer).0);
        let option_height =
            f32::from(self.text_line_height.to_absolute(Pixels(text_size))) + self.padding.y();

        let offset = viewport.y - bounds.y;
        let start = (offset / option_height) as usize;
        let end = ((offset + viewport.height) / option_height).ceil() as usize;

        let visible_options = &self.options[start..end.min(self.options.len())];

        for (i, option) in visible_options.iter().enumerate() {
            let i = start + i;

            let bounds = Rectangle {
                x: bounds.x,
                y: option_height.mul_add(i as f32, bounds.y),
                width: bounds.width,
                height: option_height,
            };

            let hovered_guard = self.hovered_option.lock().unwrap();

            let (color, font) = if self.selected_option == Some(i) {
                // lume: highlights inset from the edge, with their own radius.
                let item_x = bounds.x + LUME_ITEM_INSET;
                let item_width = LUME_ITEM_INSET.mul_add(-2.0, bounds.width);

                renderer.fill_quad(
                    renderer::Quad {
                        bounds: Rectangle {
                            x: item_x,
                            width: item_width,
                            ..bounds
                        },
                        border: Border {
                            radius: LUME_ITEM_RADIUS.into(),
                            ..Default::default()
                        },
                        shadow: Shadow::default(),
                        snap: true,
                    },
                    appearance.selected_background,
                );

                // lume: the app's check if it gave one, centered in a 15 px
                // slot 8 px in from the highlight's right end.
                let (handle, size) = LUME_CHECK
                    .get()
                    .cloned()
                    .unwrap_or_else(|| (crate::widget::common::object_select().clone(), 16.0));
                let svg_handle = iced_core::Svg::new(handle)
                    .color(appearance.selected_text_color)
                    .border_radius(appearance.border_radius);

                let bounds = Rectangle {
                    x: item_x + item_width - 8.0 - (15.0 + size) / 2.0,
                    y: bounds.y + (bounds.height - size) / 2.0,
                    width: size,
                    height: size,
                };
                svg::Renderer::draw_svg(renderer, svg_handle, bounds, bounds);

                (appearance.selected_text_color, crate::font::default())
            } else if *hovered_guard == Some(i) {
                // lume: highlights inset from the edge, with their own radius.
                let item_x = bounds.x + LUME_ITEM_INSET;
                let item_width = LUME_ITEM_INSET.mul_add(-2.0, bounds.width);

                renderer.fill_quad(
                    renderer::Quad {
                        bounds: Rectangle {
                            x: item_x,
                            width: item_width,
                            ..bounds
                        },
                        border: Border {
                            radius: LUME_ITEM_RADIUS.into(),
                            ..Default::default()
                        },
                        shadow: Shadow::default(),
                        snap: true,
                    },
                    appearance.hovered_background,
                );

                (appearance.hovered_text_color, crate::font::default())
            } else {
                (appearance.text_color, crate::font::default())
            };

            let mut bounds = Rectangle {
                x: bounds.x + self.padding.left,
                y: bounds.center_y(),
                width: f32::INFINITY,
                ..bounds
            };

            if let Some(handle) = self.icons.get(i) {
                // lume: a 16 px icon centered on the row (`bounds.y` is its
                // middle here); the text 8 px after it, as SettingsSelect's
                // rows.
                let icon_bounds = Rectangle {
                    x: bounds.x,
                    y: bounds.y - LUME_ROW_ICON / 2.0,
                    width: LUME_ROW_ICON,
                    height: LUME_ROW_ICON,
                };

                bounds.x += 24.0;
                icon::draw(renderer, handle, icon_bounds);
            }

            text::Renderer::fill_text(
                renderer,
                Text {
                    content: option.as_ref().to_string(),
                    bounds: bounds.size(),
                    size: Pixels(text_size),
                    line_height: self.text_line_height,
                    font,
                    align_x: text::Alignment::Left,
                    align_y: alignment::Vertical::Center,
                    shaping: text::Shaping::Advanced,
                    wrapping: text::Wrapping::default(),
                    ellipsize: text::Ellipsize::default(),
                },
                bounds.position(),
                color,
                *viewport,
            );
        }
    }
}

impl<'a, S: AsRef<str>, Message: 'a> From<List<'a, S, Message>>
    for Element<'a, Message, crate::Theme, crate::Renderer>
where
    [S]: std::borrow::ToOwned,
    Message: Clone,
{
    fn from(list: List<'a, S, Message>) -> Self {
        Element::new(list)
    }
}
