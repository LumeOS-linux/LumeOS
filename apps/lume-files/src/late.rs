// SPDX-License-Identifier: GPL-3.0-only
//! A click is of what was under the pointer when the button went down.
//!
//! The events of a batch all come with where the pointer is at the end of it.
//! With the app late, a click in the middle of the batch would be of what the
//! pointer is on by then: another file, opened or written over. This is around
//! the whole window and hears every movement, each with its own position: the
//! button's are given with the last one before them. The movements come as
//! they did, but for those of a click ([`HELD`]).

use std::time::Instant;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay};
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector, window};

/// With the button down, the movements up to the first this far from where it
/// went down are given with their own positions too: the hand trembles in a
/// click, and with where the pointer went after it, it would be a drag. More
/// than any distance a drag starts at (`dnd::THRESHOLD`).
const HELD: f32 = 12.0;

/// Where the pointer was, as far as is known for sure.
#[derive(Debug, Default)]
struct Pointer {
    /// At the last movement heard; None when it may have gone elsewhere since.
    at: Option<Point>,
    /// Where the last frame had it instead, and which that was: with a batch
    /// still to come.
    ahead: Option<(Point, Instant)>,
    /// Where the button that is down went down.
    down: Option<Point>,
}

fn apart(a: Point, b: Point) -> f32 {
    (a.x - b.x).hypot(a.y - b.y)
}

impl Pointer {
    /// `event` came with the pointer at `cursor`: where it is to be for it.
    fn of(&mut self, event: &Event, cursor: mouse::Cursor) -> mouse::Cursor {
        // Under a menu or past the window's edge it is nowhere, and stays so.
        let own = |at: Option<Point>| match (cursor, at) {
            (mouse::Cursor::Available(_), Some(at)) => mouse::Cursor::Available(at),
            _ => cursor,
        };
        match event {
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                (self.at, self.ahead) = (Some(*position), None);
                let Some(down) = self.down else { return cursor };
                if apart(down, *position) >= HELD {
                    self.down = None;
                }
                own(self.at)
            }
            Event::Mouse(mouse::Event::ButtonPressed(_)) => {
                let cursor = own(self.at);
                self.down = cursor.position();
                cursor
            }
            Event::Mouse(mouse::Event::ButtonReleased(_)) => {
                self.down = None;
                own(self.at)
            }
            Event::Mouse(mouse::Event::CursorEntered | mouse::Event::CursorLeft)
            | Event::Dnd(_)
            | Event::Window(window::Event::Resized(_) | window::Event::Rescaled(_)) => {
                *self = Self::default();
                cursor
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                self.frame(*now, cursor);
                cursor
            }
            _ => cursor,
        }
    }

    /// A frame knows of the movements that are still to come. They come before
    /// the next one: when two have the pointer at the same other place, nobody
    /// is going to tell of how it got there. One frame may be told a few times
    /// over, with the same `time`.
    fn frame(&mut self, time: Instant, cursor: mouse::Cursor) {
        let (Some(at), mouse::Cursor::Available(now)) = (self.at, cursor) else {
            (self.at, self.ahead) = (None, None);
            return;
        };
        if apart(at, now) < 0.5 {
            self.ahead = None;
            return;
        }
        match self.ahead {
            Some((_, frame)) if frame == time => {}
            Some((before, _)) if apart(before, now) < 0.5 => (self.at, self.ahead) = (None, None),
            _ => self.ahead = Some((now, time)),
        }
    }
}

/// `content`, the whole of a window, with each click where it was made.
pub fn clicks<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(Clicks { content: content.into() })
}

struct Clicks<'a, M> {
    content: Element<'a, M>,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Clicks<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Pointer>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Pointer::default())
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut cosmic::iced::advanced::clipboard::DndDestinationRectangles,
    ) {
        self.content.as_widget().drag_destinations(&tree.children[0], layout, renderer, dnd_rectangles);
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
        let cursor = tree.state.downcast_mut::<Pointer>().of(event, cursor);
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
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let Tree { state, children, .. } = tree;
        let over = self.content.as_widget_mut().overlay(&mut children[0], layout, renderer, viewport, translation);
        if over.is_some() {
            // It hears the pointer first, and may keep what it hears.
            *state.downcast_mut::<Pointer>() = Pointer::default();
        }
        over
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::mouse::{Button, ScrollDelta};
    use cosmic::iced::touch;
    use mouse::Cursor::{Available, Levitating, Unavailable};

    const A: Point = Point::new(100.0, 100.0);
    const FAR: Point = Point::new(400.0, 700.0);
    const PRESS: Event = Event::Mouse(mouse::Event::ButtonPressed(Button::Left));
    const RELEASE: Event = Event::Mouse(mouse::Event::ButtonReleased(Button::Left));

    fn to(position: Point) -> Event {
        Event::Mouse(mouse::Event::CursorMoved { position })
    }

    /// The `n`th frame.
    fn frame(n: u32) -> Event {
        static FIRST: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let first = *FIRST.get_or_init(Instant::now);
        Event::Window(window::Event::RedrawRequested(first + n * std::time::Duration::from_millis(16)))
    }

    /// Each of `events` with the pointer already at `cursor`.
    fn given(pointer: &mut Pointer, events: &[Event], cursor: mouse::Cursor) -> Vec<mouse::Cursor> {
        events.iter().map(|event| pointer.of(event, cursor)).collect()
    }

    #[test]
    fn the_button_is_where_it_was_and_what_moves_is_where_it_is() {
        let mut p = Pointer::default();
        let b = Point::new(103.0, 98.0);
        let events = [to(FAR), to(A), PRESS, to(b), RELEASE, to(FAR)];
        let far = Available(FAR);
        // The trembling of the click with it; the others as they came.
        assert_eq!(given(&mut p, &events, far), [far, far, Available(A), Available(b), Available(b), far]);
        for button in [Button::Right, Button::Middle] {
            let press = Event::Mouse(mouse::Event::ButtonPressed(button));
            assert_eq!(given(&mut p, &[to(A), press], far)[1], Available(A), "{button:?}");
        }
    }

    #[test]
    fn a_drag_is_one_and_then_only_where_it_is() {
        let mut p = Pointer::default();
        let far = Available(FAR);
        let out = Point::new(A.x + HELD, A.y);
        let on = Point::new(A.x + 60.0, A.y);
        let events = [to(A), PRESS, to(out), to(on), RELEASE];
        assert_eq!(given(&mut p, &events, far), [far, Available(A), Available(out), far, Available(on)]);
    }

    #[test]
    fn with_no_pointer_there_is_no_click() {
        for nowhere in [Unavailable, Levitating(FAR)] {
            let mut p = Pointer::default();
            assert_eq!(given(&mut p, &[to(A), PRESS, RELEASE], nowhere), [nowhere; 3]);
        }
    }

    #[test]
    fn what_may_be_old_is_not_used() {
        let far = Available(FAR);
        let old = [
            Event::Mouse(mouse::Event::CursorLeft),
            Event::Mouse(mouse::Event::CursorEntered),
            Event::Window(window::Event::Resized(Size::new(900.0, 600.0))),
            Event::Window(window::Event::Rescaled(1.5)),
        ];
        for event in old {
            let mut p = Pointer::default();
            assert_eq!(given(&mut p, &[to(A), event.clone(), PRESS], far)[2], far, "{event:?}");
        }
        // Somebody kept the movements: the frames have it elsewhere for good.
        let mut p = Pointer::default();
        assert_eq!(given(&mut p, &[to(A), frame(1), frame(2), PRESS], far)[3], far);
    }

    #[test]
    fn a_frame_between_the_movement_and_the_click_takes_nothing() {
        let mut p = Pointer::default();
        given(&mut p, &[to(A)], Available(A));
        // The pointer went on; the click and that are still to be told.
        assert_eq!(given(&mut p, &[frame(1), PRESS, RELEASE, to(FAR)], Available(FAR))[1..3], [Available(A); 2]);
        // Nor does one told over, as when it asks for something.
        given(&mut p, &[to(A)], Available(A));
        assert_eq!(given(&mut p, &[frame(2), frame(2), frame(2), PRESS], Available(FAR))[3], Available(A));
    }

    #[test]
    fn the_wheel_and_a_finger_are_as_they_came() {
        let far = Available(FAR);
        let id = touch::Finger(1);
        let events = [
            to(A),
            Event::Mouse(mouse::Event::WheelScrolled { delta: ScrollDelta::Pixels { x: 0.0, y: -10.0 } }),
            Event::Touch(touch::Event::FingerPressed { id, position: FAR }),
            Event::Touch(touch::Event::FingerLifted { id, position: FAR }),
        ];
        assert_eq!(given(&mut Pointer::default(), &events, far), [far; 4]);
    }

    /// A menu that hears the pointer first: where it was before is forgotten.
    #[test]
    fn what_is_over_the_window_makes_it_forget() {
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        use cosmic::widget;

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let size = Size::new(300.0, 200.0);
        let (at, now) = (Point::new(20.0, 20.0), Point::new(200.0, 20.0));
        let mut run = |menu: bool, cache: Cache, events: &[Event]| {
            let half = |n: u8| widget::mouse_area(widget::Space::new().width(150.0).height(200.0)).on_press(n);
            let mut under = widget::popover(widget::row::with_children(vec![half(1).into(), half(2).into()]));
            if menu {
                under = under.popup(widget::Space::new().width(10.0).height(10.0));
            }
            let mut said = Vec::new();
            let mut ui = UserInterface::build(clicks(under), size, cache, &mut renderer);
            let _ = ui.update(events, Available(now), &mut renderer, &mut cosmic::iced::advanced::clipboard::Null, &mut said);
            (ui.into_cache(), said)
        };
        let (cache, _) = run(false, Cache::default(), &[to(at)]);
        assert_eq!(run(false, cache, &[PRESS]).1, [1], "late");
        let (cache, _) = run(false, Cache::default(), &[to(at)]);
        let (cache, _) = run(true, cache, &[]);
        assert_eq!(run(false, cache, &[PRESS]).1, [2], "the menu was there since");
    }
}
