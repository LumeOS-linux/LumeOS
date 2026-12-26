//! What a finger held on a control asks for: on a touch screen there is no
//! right button. The pointer's buttons are not looked at.

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::operation::Operation;
use cosmic::iced::advanced::widget::{Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::touch::{self, Finger};
use cosmic::iced::{Event, Length, Rectangle, Size, Vector, window};

use crate::tokens;

/// `content`, which says `held` once a finger has been on it for
/// `[window] hold_ms`. The rest of that finger is not a press of it; one lifted
/// before is, and one that leaves it is neither.
pub fn hold<'a, M: Clone + 'a>(content: impl Into<Element<'a, M>>, held: M) -> Element<'a, M> {
    let after = Duration::from_millis(u64::from(tokens::now().window.hold_ms));
    Element::new(Hold { content: content.into(), held, after })
}

struct Hold<'a, M> {
    content: Element<'a, M>,
    held: M,
    after: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Held {
    #[default]
    None,
    /// Down since before this long ago, and told of then.
    Waits(Finger, Instant),
    /// Told of: what it does from then on is not the content's.
    Told(Finger),
}

#[derive(Clone, Copy, Debug, Default)]
struct State {
    held: Held,
    /// The last to point here was a finger, and it is up or was told of: where
    /// it was is still given as the pointer's, and nothing is there.
    gone: bool,
}

impl State {
    fn hears(&mut self, event: &Event) {
        match event {
            Event::Touch(touch::Event::FingerPressed { .. })
            | Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::ButtonPressed(_)) => self.gone = false,
            Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. }) => self.gone = true,
            _ => {}
        }
    }

    /// What `content` is to be seen under.
    fn seen(&self, cursor: mouse::Cursor) -> mouse::Cursor {
        if self.gone { mouse::Cursor::Unavailable } else { cursor }
    }
}

impl<M: Clone> Widget<M, cosmic::Theme, cosmic::Renderer> for Hold<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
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

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let node = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(node.size(), vec![node])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        let Some(at) = layout.children().next() else { return };
        self.content.as_widget_mut().operate(&mut tree.children[0], at, renderer, operation);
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
        let Some(at) = layout.children().next() else { return };
        let State { held: state, gone } = {
            let state = tree.state.downcast_mut::<State>();
            let was = state.gone;
            state.hears(event);
            if state.gone != was {
                shell.request_redraw();
            }
            state
        };
        let mut event = event.clone();
        match (*state, &event) {
            // One told of may never be heard to end: another begins again.
            (Held::None | Held::Told(_), Event::Touch(touch::Event::FingerPressed { id, position })) if layout.bounds().contains(*position) => {
                let when = Instant::now() + self.after;
                *state = Held::Waits(*id, when);
                shell.request_redraw_at(when);
            }
            // A second finger, wherever it is: it is not one that holds.
            (Held::Waits(..), Event::Touch(touch::Event::FingerPressed { .. })) => *state = Held::None,
            (Held::Waits(on, _), Event::Touch(touch::Event::FingerMoved { id, position })) if *id == on && !layout.bounds().contains(*position) => {
                *state = Held::None;
            }
            (Held::Waits(on, _), Event::Touch(touch::Event::FingerLifted { id, .. } | touch::Event::FingerLost { id, .. })) if *id == on => {
                *state = Held::None;
            }
            (Held::Waits(on, when), Event::Window(window::Event::RedrawRequested(now))) => {
                if *now >= when {
                    *state = Held::Told(on);
                    *gone = true;
                    shell.publish(self.held.clone());
                } else {
                    shell.request_redraw_at(when);
                }
            }
            (Held::Told(on), Event::Touch(touch::Event::FingerLifted { id, position } | touch::Event::FingerLost { id, position })) if *id == on => {
                *state = Held::None;
                event = Event::Touch(touch::Event::FingerLost { id: *id, position: *position });
            }
            _ => {}
        }
        self.content.as_widget_mut().update(&mut tree.children[0], &event, at, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &cosmic::Renderer) -> mouse::Interaction {
        let Some(at) = layout.children().next() else { return mouse::Interaction::default() };
        self.content.as_widget().mouse_interaction(&tree.children[0], at, cursor, viewport, renderer)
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
        let Some(at) = layout.children().next() else { return };
        let cursor = tree.state.downcast_ref::<State>().seen(cursor);
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, at, cursor, viewport);
    }

    fn drag_destinations(&self, tree: &Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, rectangles: &mut DndDestinationRectangles) {
        let Some(at) = layout.children().next() else { return };
        self.content.as_widget().drag_destinations(&tree.children[0], at, renderer, rectangles);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let at = layout.children().next()?;
        self.content.as_widget_mut().overlay(&mut tree.children[0], at, renderer, viewport, translation)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let parts = [&self.content];
        let of = parts.iter().zip(layout.children()).zip(&tree.children);
        cosmic::iced_accessibility::A11yTree::join(of.map(|((part, at), tree)| part.as_widget().a11y_nodes(at, tree, cursor)))
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let parts = [&self.content];
        let of = parts.iter().zip(layout.children()).zip(&tree.children);
        of.map(|((part, at), tree)| part.as_widget().a11y_covers(at, tree, out))
        .for_each(drop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::Point;

    #[test]
    fn a_finger_that_is_gone_points_at_nothing() {
        let (id, position) = (Finger(1), Point::new(5.0, 5.0));
        let at = mouse::Cursor::Available(position);
        let mut state = State::default();
        let mut after = |event: Event| {
            state.hears(&event);
            state.seen(at)
        };
        assert_eq!(after(Event::Touch(touch::Event::FingerPressed { id, position })), at);
        assert_eq!(after(Event::Touch(touch::Event::FingerMoved { id, position })), at);
        assert_eq!(after(Event::Touch(touch::Event::FingerLifted { id, position })), mouse::Cursor::Unavailable);
        // Whatever is drawn before something points again.
        assert_eq!(after(Event::Window(window::Event::Focused)), mouse::Cursor::Unavailable);
        assert_eq!(after(Event::Mouse(mouse::Event::CursorMoved { position })), at);
        assert_eq!(after(Event::Touch(touch::Event::FingerLost { id, position })), mouse::Cursor::Unavailable);
        assert_eq!(after(Event::Touch(touch::Event::FingerPressed { id, position })), at);
    }
}
