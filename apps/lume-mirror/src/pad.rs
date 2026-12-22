//! The glass over the phone's screen: what touches it goes to the phone, and
//! nothing is drawn for it. Its border moves the window, and the corner at
//! the end sizes it.

use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, renderer};
use cosmic::iced::{Event, Length, Point, Rectangle, Size, touch};

use crate::input::{self, Message as Told, Touch};

/// How far from the corner its border sizes the window.
const CORNER: f32 = 60.0;
/// Android scrolls 64 dp a step, and a phone is about as many dp wide as it is
/// pixels here: the page keeps under the fingers.
const STEP: f32 = 61.0;
/// The mouse, among the fingers.
const MOUSE: u8 = 255;

#[derive(Debug, Clone)]
pub enum Done {
    Told(Told),
    Drag,
    /// The corner is here now.
    Size(Point),
}

#[derive(Default)]
struct State {
    /// Where the pointer is as of the event at hand. Events come in batches,
    /// and the cursor that comes with them is where it was after the last one:
    /// a press there is somewhere else.
    pointer: Option<Point>,
    pressed: bool,
    sizing: bool,
    /// The fingers on the screen, by the number the phone knows them by.
    fingers: Vec<Option<touch::Finger>>,
}

impl State {
    fn finger(&mut self, id: touch::Finger, new: bool) -> Option<u8> {
        if let Some(i) = self.fingers.iter().position(|f| *f == Some(id)) {
            return Some(i as u8);
        }
        if !new {
            return None;
        }
        let i = self.fingers.iter().position(Option::is_none).unwrap_or_else(|| {
            self.fingers.push(None);
            self.fingers.len() - 1
        });
        self.fingers[i] = Some(id);
        Some(i as u8)
    }
}

/// `border` is around the screen, all the way.
pub struct Pad<M> {
    border: f32,
    on: Box<dyn Fn(Done) -> M>,
}

pub fn pad<M>(border: f32, on: impl Fn(Done) -> M + 'static) -> Pad<M> {
    Pad { border, on: Box::new(on) }
}

impl<M> Pad<M> {
    fn is_corner(&self, bounds: Rectangle, at: Point) -> bool {
        let (x, y) = (bounds.width - (at.x - bounds.x), bounds.height - (at.y - bounds.y));
        // The border bends in: half of it more, where it does.
        let edge = self.border * 1.5;
        (x <= edge && y <= CORNER) || (y <= edge && x <= CORNER) || (x + y <= CORNER * 0.45)
    }

    fn hear(
        &self,
        state: &mut State,
        event: &Event,
        bounds: Rectangle,
        cursor: Option<Point>,
        done: &mut dyn FnMut(Done),
    ) {
        let screen = bounds.shrink(self.border);
        let at = |p: Point| input::fraction(Point::new(p.x - screen.x, p.y - screen.y), screen.size());
        let touches = |what, id, p| Done::Told(Told::Touch { what, id, at: at(p) });
        // Not known yet: we have just come under it.
        let pointer = state.pointer.or(cursor);
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(button)) => {
                let Some(p) = pointer.filter(|p| bounds.contains(*p)) else { return };
                match button {
                    mouse::Button::Left if self.is_corner(bounds, p) => state.sizing = true,
                    mouse::Button::Left if !screen.contains(p) => done(Done::Drag),
                    mouse::Button::Left => {
                        state.pressed = true;
                        done(touches(Touch::Down, MOUSE, p));
                    }
                    mouse::Button::Right | mouse::Button::Back => {
                        input::press(input::BACK).into_iter().for_each(|m| done(Done::Told(m)));
                    }
                    mouse::Button::Middle => {
                        input::press(input::HOME).into_iter().for_each(|m| done(Done::Told(m)));
                    }
                    _ => {}
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                state.pointer = Some(*position);
                if state.sizing {
                    done(Done::Size(*position));
                } else if state.pressed {
                    done(touches(Touch::Move, MOUSE, *position));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.sizing = false;
                if std::mem::take(&mut state.pressed) {
                    done(touches(Touch::Up, MOUSE, pointer.unwrap_or(screen.center())));
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                state.pointer = None;
                state.sizing = false;
                if std::mem::take(&mut state.pressed) {
                    // The phone lets go of all of them.
                    state.fingers.clear();
                    done(touches(Touch::Cancel, MOUSE, screen.center()));
                }
            }
            // The window tells the phone.
            Event::Window(cosmic::iced::window::Event::Unfocused) => {
                *state = State { pointer: state.pointer, ..State::default() };
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let Some(p) = pointer.filter(|p| screen.contains(*p)) else { return };
                let (x, y) = match *delta {
                    mouse::ScrollDelta::Lines { x, y } => (x, y),
                    mouse::ScrollDelta::Pixels { x, y } => (x / STEP, y / STEP),
                };
                if x != 0.0 || y != 0.0 {
                    done(Done::Told(Told::Scroll { at: at(p), x: -x, y }));
                }
            }
            Event::Touch(event) => {
                let (what, id, p) = match *event {
                    touch::Event::FingerPressed { id, position } if screen.contains(position) => {
                        (Touch::Down, id, position)
                    }
                    touch::Event::FingerPressed { position, .. } if bounds.contains(position) => {
                        done(Done::Drag);
                        return;
                    }
                    touch::Event::FingerPressed { .. } => return,
                    touch::Event::FingerMoved { id, position } => (Touch::Move, id, position),
                    touch::Event::FingerLifted { id, position } => (Touch::Up, id, position),
                    touch::Event::FingerLost { id, position } => (Touch::Cancel, id, position),
                };
                let Some(number) = state.finger(id, what == Touch::Down) else { return };
                done(touches(what, number, p));
                match what {
                    Touch::Up => state.fingers[usize::from(number)] = None,
                    // The phone lets go of all of them.
                    Touch::Cancel => state.fingers.clear(),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Pad<M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _: &mut Tree, _: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &cosmic::Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        self.hear(state, event, layout.bounds(), cursor.position(), &mut |done| shell.publish((self.on)(done)));
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let sizing = tree.state.downcast_ref::<State>().sizing;
        match cursor.position_over(layout.bounds()) {
            Some(p) if sizing || self.is_corner(layout.bounds(), p) => mouse::Interaction::ResizingDiagonallyDown,
            _ => mouse::Interaction::None,
        }
    }

    fn draw(
        &self,
        _: &Tree,
        _: &mut cosmic::Renderer,
        _: &cosmic::Theme,
        _: &renderer::Style,
        _: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
    }
}

impl<'a, M: 'a> From<Pad<M>> for cosmic::Element<'a, M> {
    fn from(pad: Pad<M>) -> Self {
        cosmic::Element::new(pad)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingers_keep_their_number_and_free_ones_are_used_again() {
        let mut state = State::default();
        let finger = touch::Finger;
        assert_eq!(state.finger(finger(90), true), Some(0));
        assert_eq!(state.finger(finger(91), true), Some(1));
        assert_eq!(state.finger(finger(90), false), Some(0));
        // A move of one that never came down on the screen.
        assert_eq!(state.finger(finger(92), false), None);
        state.fingers[0] = None;
        assert_eq!(state.finger(finger(93), true), Some(0));
    }

    /// What came of `events`, all handed over at once: the pointer is at the
    /// last place already when the first of them is looked at.
    fn batch(events: &[mouse::Event]) -> Vec<Done> {
        let (pad, mut state, mut all) = (pad(5.0, |_| ()), State::default(), Vec::new());
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(374.0, 790.0));
        let last = events.iter().rev().find_map(|e| match e {
            mouse::Event::CursorMoved { position } => Some(*position),
            _ => None,
        });
        for event in events {
            pad.hear(&mut state, &Event::Mouse(*event), bounds, last, &mut |done| all.push(done));
        }
        all
    }

    fn moved(x: f32, y: f32) -> mouse::Event {
        mouse::Event::CursorMoved { position: Point::new(x, y) }
    }

    const PRESS: mouse::Event = mouse::Event::ButtonPressed(mouse::Button::Left);
    const RELEASE: mouse::Event = mouse::Event::ButtonReleased(mouse::Button::Left);

    #[test]
    fn a_quick_pull_at_the_corner_is_one() {
        let all = batch(&[moved(370.0, 778.0), PRESS, moved(340.0, 720.0), moved(310.0, 660.0), RELEASE]);
        assert!(matches!(all[..], [Done::Size(_), Done::Size(at)] if at == Point::new(310.0, 660.0)), "{all:?}");
    }

    #[test]
    fn a_quick_swipe_begins_where_the_finger_did() {
        let all = batch(&[moved(187.0, 700.0), PRESS, moved(187.0, 100.0), RELEASE]);
        let places: Vec<_> = all
            .iter()
            .map(|done| match done {
                Done::Told(Told::Touch { what, at, .. }) => (*what, (at.y * 780.0).round()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(places, [(Touch::Down, 695.0), (Touch::Move, 95.0), (Touch::Up, 95.0)]);
    }

    #[test]
    fn only_the_corner_at_the_end_sizes_the_window() {
        let pad = pad(5.0, |_| ());
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(374.0, 790.0));
        for (x, y) in [(372.0, 760.0), (340.0, 788.0), (362.0, 778.0)] {
            assert!(pad.is_corner(bounds, Point::new(x, y)), "{x} {y}");
        }
        for (x, y) in [(2.0, 788.0), (187.0, 788.0), (372.0, 400.0), (340.0, 760.0), (187.0, 395.0)] {
            assert!(!pad.is_corner(bounds, Point::new(x, y)), "{x} {y}");
        }
    }
}
