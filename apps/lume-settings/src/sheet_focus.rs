//! The keyboard under a sheet. While one is up the page has none of it: Tab goes
//! round in the sheet, no key pressed gets to what is covered, and what had the
//! focus lets go. When it closes the focus is again on what opened it: what is
//! under the sheet stays as it was, so the place of the widget among all that
//! take the keyboard says which it is; the buttons have no name of their own.

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::operation::focusable::{self, Focusable, unfocus};
use cosmic::iced::advanced::widget::operation::{Outcome, then};
use cosmic::iced::advanced::widget::{Id, Operation, Tree, Widget, operate, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::{Event, Length, Rectangle, Size, Task, Vector, keyboard};

use crate::Message;
use crate::sections::Section;

/// Has [`Under`] see that a sheet came, or went.
pub fn turned() -> Task<cosmic::Action<Message>> {
    operate(focusable::count()).discard()
}

/// Where the keyboard starts in a sheet that came: in one with no field, on the
/// first button of the row it ends with, the one that changes nothing.
pub fn start() -> Task<cosmic::Action<Message>> {
    operate(first::<()>()).discard()
}

pub(crate) fn first<T: Send + 'static>() -> impl Operation<T> {
    then(Inside::default(), |all: Inside| Nth { at: if all.field { usize::MAX } else { all.foot }, seen: 0 })
}

/// What a sheet has that takes the keyboard, the page under it left out.
#[derive(Debug, Clone, Copy, Default)]
struct Inside {
    total: usize,
    /// The first of the row the last one is in, and the middle of that row.
    foot: usize,
    row: Option<f32>,
    field: bool,
}

impl Operation<Inside> for Inside {
    fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, _: &mut dyn Focusable) {
        let middle = bounds.center_y();
        if self.row.is_none_or(|row| (row - middle).abs() > 1.0) {
            self.foot = self.total;
        }
        self.row = Some(middle);
        self.total += 1;
    }

    fn text_input(&mut self, _: Option<&Id>, _: Rectangle, _: &mut dyn cosmic::iced::advanced::widget::operation::TextInput) {
        self.field = true;
    }

    fn traverse(&mut self, on: &mut dyn FnMut(&mut dyn Operation<Inside>)) {
        on(self);
    }

    fn finish(&self) -> Outcome<Inside> {
        Outcome::Some(*self)
    }
}

/// The window's content, `covered` by a sheet of `page` or not. Always there,
/// so that the state of what is in it stays.
pub fn under<'a>(content: impl Into<Element<'a, Message>>, page: Section, covered: bool) -> Under<'a> {
    Under { content: content.into(), page, covered }
}

pub struct Under<'a> {
    content: Element<'a, Message>,
    page: Section,
    covered: bool,
}

/// Since the sheet came: of which page, and where the keyboard was, if
/// somewhere.
#[derive(Default)]
struct Held(Option<(Section, Option<usize>)>);

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for Under<'_> {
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
        let held = tree.state.downcast_mut::<Held>();
        let child = &mut tree.children[0];
        let content = self.content.as_widget_mut();
        if self.covered {
            // A sheet of another page may come with no frame in between.
            if held.0.is_none_or(|(page, _)| page != self.page) {
                let mut count = focusable::count();
                content.operate(child, layout, renderer, &mut cosmic::iced::advanced::widget::operation::black_box(&mut count));
                let at = if let Outcome::Some(all) = count.finish() { all.focused } else { None };
                held.0 = Some((self.page, at));
            }
            content.operate(child, layout, renderer, &mut unfocus::<()>());
            // What is not of the keyboard (a scroll) still gets there.
            content.operate(child, layout, renderer, &mut NoFocus(operation));
            return;
        }
        // Another page has other widgets there.
        if let Some((page, Some(at))) = held.0.take()
            && page == self.page
        {
            content.operate(child, layout, renderer, &mut Nth { at, seen: 0 });
        }
        content.operate(child, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if self.covered && matches!(event, Event::Keyboard(keyboard::Event::KeyPressed { .. })) {
            return;
        }
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &cosmic::Renderer) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out);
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
    ) -> Option<overlay::Element<'b, Message, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }

    fn drag_destinations(&self, tree: &Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, rectangles: &mut DndDestinationRectangles) {
        self.content.as_widget().drag_destinations(&tree.children[0], layout, renderer, rectangles);
    }
}

impl<'a> From<Under<'a>> for Element<'a, Message> {
    fn from(under: Under<'a>) -> Self {
        Element::new(under)
    }
}

/// An operation that does not see what takes the keyboard.
struct NoFocus<'a>(&'a mut dyn Operation);

impl Operation for NoFocus<'_> {
    fn traverse(&mut self, on: &mut dyn FnMut(&mut dyn Operation)) {
        self.0.traverse(&mut |inner| on(&mut NoFocus(inner)));
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        self.0.container(id, bounds);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        state: &mut dyn cosmic::iced::advanced::widget::operation::Scrollable,
    ) {
        self.0.scrollable(id, bounds, content_bounds, translation, state);
    }

    fn text(&mut self, id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.0.text(id, bounds, text);
    }

    fn custom(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn std::any::Any) {
        self.0.custom(id, bounds, state);
    }
}

/// Focuses the widget at a place, and no other.
pub struct Nth {
    pub at: usize,
    pub seen: usize,
}

impl<T> Operation<T> for Nth {
    fn focusable(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
        if self.seen == self.at {
            state.focus();
        } else {
            state.unfocus();
        }
        self.seen += 1;
    }

    fn traverse(&mut self, on: &mut dyn FnMut(&mut dyn Operation<T>)) {
        on(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::Point;

    struct Button;

    impl Focusable for Button {
        fn is_focused(&self) -> bool {
            false
        }
        fn focus(&mut self) {}
        fn unfocus(&mut self) {}
    }

    /// The buttons in the middle of a sheet are not where it starts.
    #[test]
    fn a_sheet_starts_in_the_row_it_ends_with() {
        let button = |x: f32, y: f32, high: f32| Rectangle::new(Point::new(x, y), Size::new(80.0, high));
        let start = |all: &[Rectangle]| {
            let mut inside = Inside::default();
            for bounds in all {
                Operation::<Inside>::focusable(&mut inside, None, *bounds, &mut Button);
            }
            inside.foot
        };
        let (copy, restart) = (button(0.0, 100.0, 28.0), button(90.0, 100.0, 28.0));
        assert_eq!(start(&[copy, restart, button(0.0, 200.0, 32.0)]), 2, "one alone");
        assert_eq!(start(&[copy, button(0.0, 200.0, 32.0), button(90.0, 202.0, 28.0)]), 1, "two, of two heights");
        assert_eq!(start(&[button(0.0, 200.0, 32.0)]), 0);
    }
}
