// SPDX-License-Identifier: GPL-3.0-or-later
//! Relief: the depth of what sits on a popup's glass (F70, the approved
//! preview's `.novo` rules), drawn by the client, never by lume-comp's shader.
//! A plate with a top-to-bottom gradient, a one-physical-pixel specular line
//! along its top (and a fainter one along its bottom) between the corners, a
//! light ring inside its edge, a dark wire outside it and up to two short
//! shadows. What CSS does with `inset` shadows is drawn here as those lines:
//! iced draws one shadow per quad, outside it.
//!
//! All of it is drawn inside a popup's card, over it: the card's own opacity
//! (Settings > Appearance > Popup transparency) stays what lume-comp reads.

use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::operation::Operation;
use cosmic::iced::advanced::widget::tree::{self, Tree};
use cosmic::iced::advanced::widget::{Id, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, overlay};
use cosmic::iced::gradient::Linear;
use cosmic::iced::{
    Background, Border, Color, Event, Gradient, Length, Radians, Rectangle, Shadow, Size, Vector, mouse,
};

use crate::frame::physical_px;

/// The depth of a plate on the glass (see the module).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Relief {
    /// Top, middle (at `mid` of the height) and bottom of its gradient.
    pub fill: [Color; 3],
    pub mid: f32,
    /// One physical pixel just inside the edge.
    pub ring: Color,
    /// One physical pixel along the top and along the bottom, inside,
    /// between the corners: the specular light (or a concave shade).
    pub top: Color,
    pub bottom: Color,
    /// One physical pixel just outside the edge.
    pub wire: Color,
    /// Short shadows under it.
    pub shadows: [Shadow; 2],
}

impl Relief {
    /// Its gradient, top to bottom.
    pub fn background(&self) -> Background {
        Background::Gradient(Gradient::Linear(
            Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.0, self.fill[0])
                .add_stop(self.mid.clamp(0.01, 0.99), self.fill[1])
                .add_stop(1.0, self.fill[2]),
        ))
    }

    /// The same relief in `fill` (top, middle, bottom) instead: a hovered or
    /// a lit plate.
    #[must_use]
    pub fn filled(mut self, fill: [Color; 3]) -> Relief {
        self.fill = fill;
        self
    }
}

/// Where along a top or bottom edge of a plate of `radius` a line one pixel
/// in can be drawn: from `reach` past each end, where the corner's arc is
/// within a third of a pixel of the edge.
fn line_reach(radius: f32) -> f32 {
    (radius - (0.66 * radius).max(0.0).sqrt()).max(0.0)
}

/// A line along a plate's edge, fading in and out at its ends.
fn edge_line<R: renderer::Renderer>(renderer: &mut R, b: Rectangle, radius: f32, y: f32, px: f32, color: Color) {
    if color.a <= 0.0 {
        return;
    }
    let reach = line_reach(radius);
    let width = b.width - 2.0 * reach;
    if width <= 2.0 * px {
        return;
    }
    let fade = (radius * 0.35).min(width * 0.25).max(0.0) / width;
    let clear = Color { a: 0.0, ..color };
    let gradient = Linear::new(Radians(std::f32::consts::FRAC_PI_2))
        .add_stop(0.0, clear)
        .add_stop(fade.clamp(0.0, 0.49), color)
        .add_stop((1.0 - fade).clamp(0.51, 1.0), color)
        .add_stop(1.0, clear);
    renderer.fill_quad(
        renderer::Quad {
            bounds: Rectangle { x: b.x + reach, y, width, height: px },
            border: Border::default(),
            shadow: Shadow::default(),
            snap: false,
        },
        Background::Gradient(Gradient::Linear(gradient)),
    );
}

/// Draws `relief` at `bounds` with corners of `radius`, at `scale` (the
/// window's, for its physical pixels): what a [`Relieved`] draws under its
/// content, for widgets that draw their own plates (a slider's track).
pub fn draw<R: renderer::Renderer>(renderer: &mut R, bounds: Rectangle, radius: f32, relief: &Relief, scale: f32) {
    if !(bounds.width > 0.0 && bounds.height > 0.0) {
        return;
    }
    let px = physical_px(scale);
    let radius = radius.clamp(0.0, bounds.width.min(bounds.height) / 2.0);
    for s in relief.shadows {
        if s.color.a > 0.0 {
            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    border: Border { radius: radius.into(), ..Border::default() },
                    shadow: s,
                    snap: false,
                },
                Background::Color(Color::TRANSPARENT),
            );
        }
    }
    if relief.wire.a > 0.0 {
        renderer.fill_quad(
            renderer::Quad {
                bounds: bounds.expand(px),
                border: Border { radius: (radius + px).into(), width: px, color: relief.wire },
                shadow: Shadow::default(),
                snap: false,
            },
            Background::Color(Color::TRANSPARENT),
        );
    }
    renderer.fill_quad(
        renderer::Quad {
            bounds,
            border: Border {
                radius: radius.into(),
                width: if relief.ring.a > 0.0 { px } else { 0.0 },
                color: relief.ring,
            },
            shadow: Shadow::default(),
            snap: false,
        },
        relief.background(),
    );
    edge_line(renderer, bounds, radius, bounds.y, px, relief.top);
    edge_line(renderer, bounds, radius, bounds.y + bounds.height - px, px, relief.bottom);
}

/// `content` on a plate of `relief` with corners of `radius`. Everything but
/// the drawing is the content's.
pub fn relief<'a, Message>(
    content: impl Into<cosmic::Element<'a, Message>>,
    relief: Relief,
    radius: f32,
) -> Relieved<'a, Message> {
    Relieved { content: content.into(), relief, radius }
}

/// See [`relief`].
pub struct Relieved<'a, Message, Theme = cosmic::Theme, R = cosmic::Renderer> {
    content: cosmic::iced::Element<'a, Message, Theme, R>,
    relief: Relief,
    radius: f32,
}

impl<Message, Theme, R: renderer::Renderer> Widget<Message, Theme, R> for Relieved<'_, Message, Theme, R> {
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

    fn layout(&mut self, tree: &mut Tree, renderer: &R, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &R, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &R,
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
        renderer: &R,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut R,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if bounds.intersects(&viewport.expand(8.0)) {
            draw(renderer, bounds, self.radius, &self.relief, style.scale_factor as f32);
        }
        self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &R,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, R>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &R,
        dnd_rectangles: &mut DndDestinationRectangles,
    ) {
        self.content.as_widget().drag_destinations(tree, layout, renderer, dnd_rectangles);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(
        &self,
        layout: Layout<'_>,
        state: &Tree,
        cursor: mouse::Cursor,
    ) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, state, cursor)
    }

    fn id(&self) -> Option<Id> {
        self.content.as_widget().id()
    }

    fn set_id(&mut self, id: Id) {
        self.content.as_widget_mut().set_id(id);
    }
}

impl<'a, Message: 'a, Theme: 'a, R: renderer::Renderer + 'a> From<Relieved<'a, Message, Theme, R>>
    for cosmic::iced::Element<'a, Message, Theme, R>
{
    fn from(r: Relieved<'a, Message, Theme, R>) -> Self {
        cosmic::iced::Element::new(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_start_where_the_corner_meets_the_edge() {
        assert_eq!(line_reach(0.0), 0.0);
        // A capsule 54 tall: the arc is within a third of a pixel ~4.2 px
        // from where the straight edge starts.
        let r = 27.0;
        let reach = line_reach(r);
        let dx = r - reach;
        let sag = r - (r * r - dx * dx).sqrt();
        assert!(sag <= 0.34, "{sag}");
        assert!(reach > r * 0.8);
    }
}
