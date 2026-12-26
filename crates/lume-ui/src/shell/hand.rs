//! One line of a menu is lit, whether the pointer or the keyboard is on it:
//! while the keyboard is on a row, that one is drawn as if the pointer were on
//! it, and no other. The pointer that moves to another row takes it along, so
//! that Enter always does what is seen lit.

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::operation::Focusable;
use cosmic::iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector, window};

/// The rows of a menu, one under another.
pub(crate) struct Hand<'a, M> {
    rows: Element<'a, M>,
    /// Which of them can be chosen.
    takes: Vec<bool>,
}

/// `rows`, a column of as many as `takes` tells of.
pub(crate) fn hand<'a, M: 'a>(rows: impl Into<Element<'a, M>>, takes: Vec<bool>) -> Element<'a, M> {
    Element::new(Hand { rows: rows.into(), takes })
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct At {
    /// The row with the keyboard.
    row: Option<usize>,
    /// Where the pointer was last told to be.
    pointer: Option<Point>,
}

/// Asks where the keyboard is.
struct Ask(Option<Rectangle>);

impl Operation for Ask {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        if state.is_focused() {
            self.0 = Some(bounds);
        }
    }
}

/// Gives it to what is in `0`.
struct Give(Rectangle);

impl Operation for Give {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        if self.0.contains(bounds.center()) { state.focus() } else { state.unfocus() }
    }
}

impl<M> Hand<'_, M> {
    fn row_at(&self, layout: Layout<'_>, point: Point) -> Option<(usize, Rectangle)> {
        let rows = layout.children().map(|row| row.bounds()).zip(&self.takes).enumerate();
        rows.filter(|(_, (_, takes))| **takes).map(|(i, (bounds, _))| (i, bounds)).find(|(_, bounds)| bounds.contains(point))
    }

    /// Whether the keyboard went to another row, or away.
    fn ask(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer) -> bool {
        let mut asked = Ask(None);
        self.rows.as_widget_mut().operate(&mut tree.children[0], layout, renderer, &mut asked);
        let row = asked.0.and_then(|of| self.row_at(layout, of.center())).map(|(row, _)| row);
        std::mem::replace(&mut tree.state.downcast_mut::<At>().row, row) != row
    }

    /// Where the rows are drawn to have the pointer.
    fn drawn(&self, at: At, layout: Layout<'_>, cursor: mouse::Cursor) -> mouse::Cursor {
        let row = at.row.and_then(|row| layout.children().nth(row));
        row.map_or(cursor, |row| mouse::Cursor::Available(row.bounds().center()))
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Hand<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<At>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(At::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.rows)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.rows));
    }

    fn size(&self) -> Size<Length> {
        self.rows.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.rows.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.rows.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.rows.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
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
        match event {
            // The frame that is about to be drawn: whatever moved it is done.
            Event::Window(window::Event::RedrawRequested(_)) => {
                self.ask(tree, layout, renderer);
            }
            Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::ButtonPressed(_)) => {
                let at = tree.state.downcast_mut::<At>();
                let was = std::mem::replace(&mut at.pointer, cursor.position());
                // A menu that opens, or scrolls, under a pointer that is
                // still takes the keyboard from nobody.
                let hand = matches!(event, Event::Mouse(mouse::Event::ButtonPressed(_))) || was.is_some_and(|was| cursor.position().is_some_and(|now| now != was));
                let on = at.row;
                if hand
                    && on.is_some()
                    && let Some((row, bounds)) = cursor.position_over(*viewport).and_then(|point| self.row_at(layout, point))
                    && on != Some(row)
                {
                    self.rows.as_widget_mut().operate(&mut tree.children[0], layout, renderer, &mut Give(bounds));
                    self.ask(tree, layout, renderer);
                    shell.request_redraw();
                }
            }
            _ => {}
        }
        self.rows.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.rows.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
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
        let cursor = self.drawn(*tree.state.downcast_ref::<At>(), layout, cursor);
        self.rows.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.rows.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }

    fn drag_destinations(&self, tree: &Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, dnd_rectangles: &mut DndDestinationRectangles) {
        self.rows.as_widget().drag_destinations(&tree.children[0], layout, renderer, dnd_rectangles);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.rows.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.rows.as_widget().a11y_covers(layout, &tree.children[0], out)
    }
}

#[cfg(test)]
mod tests {
    use cosmic::widget;

    use super::*;

    /// Three rows 20 tall, the second one not to be chosen.
    struct Bench {
        hand: Hand<'static, u8>,
        tree: Tree,
        node: layout::Node,
        renderer: cosmic::Renderer,
    }

    impl Bench {
        fn new() -> Self {
            let new = <cosmic::Renderer as renderer::Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
            let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
            let row = |i: u8| widget::button::custom(widget::Space::new().width(100.0).height(20.0)).padding(0).on_press(i).into();
            let rows = widget::column::with_children((0..3).map(row).collect::<Vec<Element<'static, u8>>>());
            let mut hand = Hand { rows: rows.into(), takes: vec![true, false, true] };
            let mut tree = Tree { tag: hand.tag(), state: hand.state(), children: hand.children(), ..Tree::empty() };
            hand.diff(&mut tree);
            let node = hand.layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(100.0, 60.0)));
            Bench { hand, tree, node, renderer }
        }

        /// The keyboard goes to the row at `y`, by Tab or an arrow.
        fn keyboard(&mut self, y: f32) {
            let of = Rectangle::new(Point::new(0.0, y - 1.0), Size::new(100.0, 2.0));
            self.hand.operate(&mut self.tree, Layout::new(&self.node), &self.renderer, &mut Give(of.expand(5.0)));
            self.send(&Event::Window(window::Event::RedrawRequested(std::time::Instant::now())), 0.0);
        }

        fn send(&mut self, event: &Event, y: f32) {
            let mut messages = Vec::new();
            let all = Rectangle::with_size(Size::new(100.0, 60.0));
            let cursor = mouse::Cursor::Available(Point::new(50.0, y));
            let layout = Layout::new(&self.node);
            self.hand.update(&mut self.tree, event, layout, cursor, &self.renderer, &mut cosmic::iced::advanced::clipboard::Null, &mut Shell::new(&mut messages), &all);
        }

        fn pointer(&mut self, y: f32) {
            self.send(&Event::Mouse(mouse::Event::CursorMoved { position: Point::new(50.0, y) }), y);
        }

        /// The middle of the row lit, with the pointer at `y`.
        fn lit(&self, y: f32) -> f32 {
            let at = *self.tree.state.downcast_ref::<At>();
            self.hand.drawn(at, Layout::new(&self.node), mouse::Cursor::Available(Point::new(50.0, y))).position().expect("it is over the menu").y
        }

        /// Where Enter goes.
        fn enter(&mut self) -> Option<f32> {
            let mut asked = Ask(None);
            self.hand.operate(&mut self.tree, Layout::new(&self.node), &self.renderer, &mut asked);
            asked.0.map(|of| of.center().y)
        }
    }

    #[test]
    fn the_row_of_the_keyboard_is_the_one_lit() {
        let mut bench = Bench::new();
        bench.pointer(10.0);
        assert_eq!((bench.lit(10.0), bench.enter()), (10.0, None), "of the pointer, while nobody typed");
        bench.keyboard(50.0);
        assert_eq!((bench.lit(10.0), bench.enter()), (50.0, Some(50.0)), "the pointer is still on the first");
    }

    #[test]
    fn a_pointer_that_moves_takes_it_along() {
        let mut bench = Bench::new();
        bench.pointer(10.0);
        bench.keyboard(50.0);
        bench.pointer(10.0);
        assert_eq!(bench.lit(10.0), 50.0, "told again of where it was");
        bench.pointer(12.0);
        assert_eq!((bench.lit(12.0), bench.enter()), (10.0, Some(10.0)));
    }

    #[test]
    fn a_row_that_cannot_be_chosen_takes_nothing() {
        let mut bench = Bench::new();
        bench.pointer(10.0);
        bench.keyboard(50.0);
        bench.pointer(30.0);
        assert_eq!((bench.lit(30.0), bench.enter()), (50.0, Some(50.0)));
    }

    /// A menu that opens under it, by a key.
    #[test]
    fn the_first_word_of_the_pointer_moves_nothing() {
        let mut bench = Bench::new();
        bench.keyboard(50.0);
        bench.pointer(10.0);
        assert_eq!(bench.enter(), Some(50.0));
        bench.pointer(11.0);
        assert_eq!(bench.enter(), Some(10.0));
    }
}
