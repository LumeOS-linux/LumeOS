//! A name that may not fit where it is written: it ends in `…` there, and is
//! whole in a tip once the pointer rests on it.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, overlay, renderer};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Event, Length, Rectangle, Size, Vector, mouse};
use cosmic::widget;
use lume_ui::shell::focus;

use crate::look::Look;
use crate::widgets::{nevoa, on_a_line};

/// `name` on one line, as `write` writes it, and whole in a tip where it is
/// cut. Today it is only [`on_a_line`].
pub fn name<'a, M: Clone + 'static>(
    name: impl Into<Cow<'a, str>>,
    write: impl Fn(Cow<'a, str>) -> widget::Text<'a, cosmic::Theme>,
    look: &Look,
) -> Element<'a, M> {
    let name = name.into();
    if !nevoa() {
        return on_a_line(write(name)).into();
    }
    let whole = write(name.clone()).wrapping(Wrapping::None).into();
    let line = on_a_line(write(name.clone()));
    Element::new(Name { line: focus::tip(line, name, look.palette), whole })
}

struct Name<'a, M> {
    /// The line, with its tip.
    line: Element<'a, M>,
    /// The same words with all the room they want: measured, never drawn.
    whole: Element<'a, M>,
}

#[derive(Default)]
struct Cut(bool);

/// Whether a line this wide is not all of one that wants `whole`.
fn cut(line: f32, whole: f32) -> bool {
    whole > line + 0.5
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Name<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Cut>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Cut::default())
    }

    fn size(&self) -> Size<Length> {
        self.line.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.line.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.line), Tree::new(&self.whole)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut [&mut self.line, &mut self.whole]);
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let line = self.line.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        let whole = self.whole.as_widget_mut().layout(&mut tree.children[1], renderer, &layout::Limits::new(Size::ZERO, Size::INFINITE));
        tree.state.downcast_mut::<Cut>().0 = cut(line.size().width, whole.size().width);
        line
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
        self.line.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.line.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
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
        // One that is all there has nothing to say: its tip never hears of
        // the pointer.
        let cursor = if tree.state.downcast_ref::<Cut>().0 { cursor } else { mouse::Cursor::Unavailable };
        self.line.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.line.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// What is in a libcosmic button of no padding, for a tip in it to be by its
/// words: the button counts its own place twice in what it says to an overlay.
pub fn in_a_button<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(InAButton(content.into()))
}

struct InAButton<'a, M>(Element<'a, M>);

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for InAButton<'_, M> {
    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.0.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.0)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.0));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.0.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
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
        self.0.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.0.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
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
        self.0.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.0.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let at = layout.bounds().position();
        self.0.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation - Vector::new(at.x, at.y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::core::renderer::Headless;

    /// Whether `words` are cut where there are `room` pixels.
    fn cut_in(words: &'static str, room: f32) -> bool {
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("a software renderer");
        let write = || widget::text(words).size(14.0).wrapping(Wrapping::None);
        let mut of: Name<'_, ()> = Name { line: crate::widgets::one_line(write()).into(), whole: write().into() };
        let mut tree = Tree::empty();
        tree.tag = of.tag();
        tree.state = of.state();
        tree.children = of.children();
        of.layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(room, 100.0)));
        tree.state.downcast_ref::<Cut>().0
    }

    #[test]
    fn only_a_name_with_no_room_has_a_tip() {
        assert!(!cut_in("Speakers", 400.0));
        assert!(cut_in("Built-in Audio Analog Stereo Speakers of the Living Room", 120.0));
        assert!(!cut(80.0, 80.4), "less than half a pixel is of the shaping");
    }
}
