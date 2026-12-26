// SPDX-License-Identifier: MPL-2.0
//! lume: draws its content faded, moved and scaled, in place, for animations
//! (a popover or dialog fading and settling in). Layout and input are the
//! content's own; only the drawing moves, so nothing jumps when it ends.

use iced_core::event::Event;
use iced_core::widget::{Operation, Tree, tree};
use iced_core::{
    Clipboard, Element, Layout, Length, Rectangle, Shell, Size, Transformation, Vector, Widget,
    layout, mouse, overlay, renderer,
};

/// Wraps `content` so it can be drawn faded, moved and scaled.
pub fn motion<'a, Message, Theme, E>(content: E) -> Motion<'a, Message, Theme, crate::Renderer>
where
    E: Into<Element<'a, Message, Theme, crate::Renderer>>,
{
    Motion { content: content.into(), opacity: 1.0, offset: Vector::ZERO, scale: 1.0, moving: false, leaving: false, passing: false }
}

#[allow(missing_debug_implementations)]
pub struct Motion<'a, Message, Theme, Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    opacity: f32,
    offset: Vector,
    scale: f32,
    moving: bool,
    leaving: bool,
    passing: bool,
}

impl<Message, Theme, Renderer> Motion<'_, Message, Theme, Renderer> {
    /// The alpha the whole content is drawn with, 0 to 1.
    #[must_use]
    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity.clamp(0.0, 1.0);
        self
    }

    /// How far the drawing is moved from its place.
    #[must_use]
    pub fn offset(mut self, offset: Vector) -> Self {
        self.offset = offset;
        self
    }

    /// The scale of the drawing around its center.
    #[must_use]
    pub fn scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    /// Whether what is inside moves by itself: it is then drawn between
    /// pixels too, as it is while this one scales it.
    #[must_use]
    pub fn moving(mut self, moving: bool) -> Self {
        self.moving = moving;
        self
    }
}

impl<Message, Theme, Renderer> Motion<'_, Message, Theme, Renderer> {
    /// Whether it is on its way out: whoever reads the window is no longer
    /// told of what is in it, however much of it still shows.
    #[must_use]
    pub fn leaving(mut self, leaving: bool) -> Self {
        self.leaving = leaving;
        self
    }

    /// Whether it is on its way in or out, by who does not know which: whoever
    /// reads the window is not told of it, and is told that there is more.
    #[must_use]
    pub fn passing(mut self, passing: bool) -> Self {
        self.passing = passing;
        self
    }

    #[cfg(feature = "a11y")]
    fn is_told(&self) -> bool {
        self.opacity >= 0.5 && !self.leaving && !self.passing
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer> for Motion<'_, Message, Theme, Renderer>
where
    Renderer: iced_core::Renderer,
{
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&mut self, tree: &mut Tree) {
        self.content.as_widget_mut().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if self.opacity <= 0.001 {
            return;
        }
        let scaled = (self.scale - 1.0).abs() >= 0.0005;
        let offset = if scaled {
            self.offset
        } else {
            // By whole pixels, all of it at once: the parts round to the pixel
            // each on its own, and would tremble against each other.
            let pixels = style.scale_factor as f32;
            let whole = |x: f32| (x * pixels).round() / pixels;
            Vector::new(whole(self.offset.x), whole(self.offset.y))
        };
        let content = |renderer: &mut Renderer, viewport: &Rectangle| {
            let draw = |renderer: &mut Renderer| {
                self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            };
            if scaled || self.moving {
                renderer.with_motion(true, draw);
            } else {
                draw(renderer);
            }
        };
        let draw = |renderer: &mut Renderer| {
            if !scaled && offset == Vector::ZERO {
                content(renderer, viewport);
                return;
            }
            let c = layout.bounds().center();
            let transformation = Transformation::translate(c.x + offset.x, c.y + offset.y)
                * Transformation::scale(self.scale)
                * Transformation::translate(-c.x, -c.y);
            // The viewport grows so a moved or grown drawing is not culled.
            let viewport = viewport.expand(64.0);
            renderer.with_transformation(transformation, |renderer| content(renderer, &viewport));
        };
        if self.opacity >= 0.999 {
            draw(renderer);
        } else {
            renderer.with_opacity(self.opacity, draw);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }

    fn drag_destinations(
        &self,
        state: &Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        dnd_rectangles: &mut iced_core::clipboard::DndDestinationRectangles,
    ) {
        self.content.as_widget().drag_destinations(state, layout, renderer, dnd_rectangles);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(
        &self,
        layout: Layout<'_>,
        state: &Tree,
        cursor: mouse::Cursor,
    ) -> iced_accessibility::A11yTree {
        if !self.is_told() {
            eprintln!("CALADO motion passando");
            return iced_accessibility::A11yTree::default().in_part(self.passing);
        }
        self.content.as_widget().a11y_nodes(layout, state, cursor)
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(
        &self,
        layout: Layout<'_>,
        state: &Tree,
        out: &mut Vec<iced_accessibility::Over>,
    ) {
        let mut inside = Vec::new();
        self.content.as_widget().a11y_covers(layout, state, &mut inside);
        // Hardly seen, it still takes the clicks that are its own.
        out.extend(inside.into_iter().filter(|o| self.is_told() || o.is_taken()));
    }
}

impl<'a, Message: 'a, Theme: 'a> From<Motion<'a, Message, Theme, crate::Renderer>>
    for Element<'a, Message, Theme, crate::Renderer>
{
    fn from(motion: Motion<'a, Message, Theme, crate::Renderer>) -> Self {
        Element::new(motion)
    }
}
