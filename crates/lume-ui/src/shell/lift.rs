//! A control on its shadows, which it loses while it is held down: pressed,
//! it is no longer raised.

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::{Event, Length, Rectangle, Size, Vector, touch};

use crate::relief::{self, Relief};

#[allow(missing_debug_implementations)]
pub(crate) struct Lift<'a, M> {
    content: Element<'a, M>,
    relief: Relief,
    radius: f32,
    under_pointer: bool,
}

impl<'a, M: 'a> Lift<'a, M> {
    pub(crate) fn new(content: impl Into<Element<'a, M>>, relief: Relief, radius: f32) -> Self {
        Lift { content: content.into(), relief, radius, under_pointer: false }
    }

    /// Raised only while the pointer is on it.
    #[must_use]
    pub(crate) fn under_pointer(mut self) -> Self {
        self.under_pointer = true;
        self
    }
}

/// `relief` as it is drawn: held (or not raised yet), without the shadows. A line stays.
fn drawn(relief: Relief, held: bool) -> Relief {
    if held { Relief { shadows: Default::default(), ..relief } } else { relief }
}

/// Whether it is held down.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Held(bool);

impl Held {
    fn after(self, event: &Event, over: bool) -> Held {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) | Event::Touch(touch::Event::FingerPressed { .. }) => Held(over),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left) | mouse::Event::CursorLeft)
            | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. }) => Held(false),
            _ => self,
        }
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Lift<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Held>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Held::default())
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
        let held = tree.state.downcast_mut::<Held>();
        let now = held.after(event, cursor.is_over(layout.bounds()));
        if *held != now {
            *held = now;
            shell.request_redraw();
        }
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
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
        let (bounds, held) = (layout.bounds(), tree.state.downcast_ref::<Held>().0);
        // As the button in it: held, and the pointer still on it.
        if bounds.intersects(&viewport.expand(8.0)) {
            let relief = drawn(self.relief, if self.under_pointer { !cursor.is_over(bounds) } else { held && cursor.is_over(bounds) });
            relief::draw(renderer, bounds, self.radius, &relief, style.scale_factor as f32);
        }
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

    fn drag_destinations(&self, tree: &Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, dnd_rectangles: &mut DndDestinationRectangles) {
        self.content.as_widget().drag_destinations(&tree.children[0], layout, renderer, dnd_rectangles);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out)
    }
}

impl<'a, M: 'a> From<Lift<'a, M>> for Element<'a, M> {
    fn from(l: Lift<'a, M>) -> Self {
        Element::new(l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_it_loses_its_shadows_and_keeps_its_line() {
        use cosmic::iced::{Color, Shadow};
        let shadow = Shadow { color: Color::BLACK, ..Default::default() };
        let clear = Color::TRANSPARENT;
        let relief =
            Relief { fill: [clear; 3], mid: 0.5, ring: clear, top: clear, bottom: clear, wire: Color::WHITE, shadows: [shadow; 2], lens: None };
        assert_eq!(drawn(relief, false), relief);
        assert_eq!(drawn(relief, true), Relief { shadows: Default::default(), ..relief });
        assert_eq!(drawn(relief, true).wire, Color::WHITE);
    }

    #[test]
    fn it_is_held_from_a_press_on_it_to_the_release() {
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        let held = Held::default().after(&press, true);
        assert_eq!(held, Held(true));
        assert_eq!(held.after(&Event::Mouse(mouse::Event::CursorMoved { position: cosmic::iced::Point::ORIGIN }), false), Held(true));
        for end in [release, Event::Mouse(mouse::Event::CursorLeft)] {
            assert_eq!(held.after(&end, false), Held(false));
        }
        assert_eq!(Held::default().after(&press, false), Held(false), "pressed elsewhere");
        assert_eq!(Held::default().after(&Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)), true), Held(false));
    }
}
