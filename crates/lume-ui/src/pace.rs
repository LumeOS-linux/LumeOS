//! Steps in time with the display.
//!
//! What moves changes on the display's refreshes only, so a travel is stepped
//! by whole refreshes ([`FrameClock`]), not by the plain time between two
//! frames, which wavers.
//!
//! [`paced`] asks for those steps: one message a frame, told while that very
//! frame is being made. `anim::frames()` tells of a frame once it is done, and
//! what moves with it is drawn on the next one.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay};
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector, keyboard, touch, window};

/// A late frame resumes the travel instead of jumping over it.
pub const MAX_DT: f32 = 1.0 / 30.0;

/// One step of a critically damped spring around 0, exact for any `dt`:
/// the new `(displacement, velocity)`.
pub fn critically_damped(x: f32, v: f32, omega: f32, dt: f32) -> (f32, f32) {
    let k = v + omega * x;
    let decay = (-omega * dt).exp();
    ((x + k * dt) * decay, (v - omega * k * dt) * decay)
}

/// The refresh period of the display the program is on, in microseconds.
static PERIOD_US: AtomicU32 = AtomicU32::new(16_667);

/// Told when the surface comes to a display.
pub fn set_refresh(hz: f32) {
    if hz.is_finite() && hz >= 20.0 {
        PERIOD_US.store((1_000_000.0 / hz).round() as u32, Ordering::Relaxed);
        // The wheel's glide samples on the same grid.
        cosmic::iced::widget::scroll_motion::set_refresh(hz);
    }
}

/// The refresh period of the display the program is on, in seconds.
pub fn period() -> f32 {
    PERIOD_US.load(Ordering::Relaxed) as f32 / 1_000_000.0
}

/// Steps a travel by whole refreshes of the display.
///
/// A frame is drawn a moment after the refresh that asked for it, and never
/// the same moment: the plain time between two of them wavers by a millisecond
/// or more, which at the speed of a page is tens of pixels of judder. What is
/// on screen changes on refreshes only, so that is what is counted.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FrameClock {
    seen: Option<Instant>,
    /// How far the travel is ahead of `seen`, in seconds.
    lead: f32,
}

impl FrameClock {
    /// Already running at `now`: the next frame counts from there.
    pub fn from(now: Instant) -> Self {
        Self { seen: Some(now), lead: 0.0 }
    }

    /// The next frame is the first of a travel.
    pub fn stop(&mut self) {
        *self = Self::default();
    }

    /// Seconds the frame at `now` moves on by.
    ///
    /// The first one has nothing to measure from, and the work it does (a new
    /// page of labels, an upload) must not count as time already travelled:
    /// it is one refresh.
    pub fn step(&mut self, now: Instant) -> f32 {
        self.advance(now, period())
    }

    fn advance(&mut self, now: Instant, period: f32) -> f32 {
        let Some(seen) = self.seen.replace(now) else {
            self.lead = 0.0;
            return period.min(MAX_DT);
        };
        let since = now.saturating_duration_since(seen).as_secs_f32();
        if since <= 0.0 {
            // The same frame, asked again.
            return 0.0;
        }
        let due = since - self.lead;
        let step = (due / period).round().max(1.0) * period;
        if since < 0.6 * period || step - due > 0.75 * period {
            // Frames come faster than the display was said to take them: the
            // plain time, then.
            self.lead = (-due).max(0.0);
            return due.clamp(0.0, MAX_DT);
        }
        self.lead = if step > MAX_DT { 0.0 } else { step - due };
        step.min(MAX_DT)
    }
}

/// A window's content that moves by itself: while it is `busy`, `on_frame` is
/// told once a frame, with the moment it began ([`FrameClock::step`] takes it),
/// and that very frame is drawn with whatever the message changed.
///
/// The message is the window's own affair: say so while handling it
/// (`window::changed`), or every window of the program is built again with it.
/// There is nothing to subscribe to, and at rest nothing is asked for.
pub fn paced<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    busy: bool,
    on_frame: impl Fn(Instant) -> M + 'a,
) -> Element<'a, M> {
    Element::new(Paced { content: content.into(), busy, on_frame: Box::new(move |now, _| on_frame(now)), on_move: None })
}

/// [`paced`], for what moves with the pointer too. The pointer waits for the
/// frame: a mouse reports its motion several times a refresh, and nobody sees
/// the positions in between. `on_frame` gets where it is over the content, if
/// it moved since the last step.
///
/// `on_move` is told instead where something happens before that frame (a
/// press, a key), so a click acts on what is under the pointer.
pub fn paced_with_pointer<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    busy: bool,
    on_frame: impl Fn(Instant, Option<Point>) -> M + 'a,
    on_move: impl Fn(Point) -> M + 'a,
) -> Element<'a, M> {
    Element::new(Paced {
        content: content.into(),
        busy,
        on_frame: Box::new(on_frame),
        on_move: Some(Box::new(on_move)),
    })
}

struct Paced<'a, M> {
    content: Element<'a, M>,
    /// It has more frames to draw, the pointer aside.
    busy: bool,
    on_frame: Box<dyn Fn(Instant, Option<Point>) -> M + 'a>,
    on_move: Option<Box<dyn Fn(Point) -> M + 'a>>,
}

#[derive(Debug, Default)]
struct Pending {
    /// Where the pointer went since the last step.
    pointer: Option<Point>,
    /// The last frame seen. One frame asks again after each message.
    frame: Option<Instant>,
}

#[derive(Debug, PartialEq)]
enum Told {
    Nothing,
    /// The pointer's position, before what is about to happen there.
    Move(Point),
    Step(Instant, Option<Point>),
    /// It waits for a frame.
    Wait,
}

impl Pending {
    /// What to tell on `event`, with the pointer `at` (`None` for who does not
    /// follow it). A pointer that left has nothing to tell.
    fn tell(&mut self, event: &Event, at: Option<Point>, busy: bool) -> Told {
        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                let wanted = busy || self.pointer.is_some();
                let again = self.frame.replace(*now) == Some(*now);
                match (wanted, again) {
                    (false, _) => Told::Nothing,
                    (true, false) => Told::Step(*now, self.pointer.take()),
                    // Stepped already, or set off by this frame: the next one.
                    (true, true) => Told::Wait,
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) | Event::Touch(touch::Event::FingerMoved { .. }) => {
                self.pointer = at;
                if at.is_some() { Told::Wait } else { Told::Nothing }
            }
            Event::Mouse(mouse::Event::CursorLeft) | Event::Touch(touch::Event::FingerLost { .. }) => {
                self.pointer = None;
                Told::Nothing
            }
            _ if acts_at_pointer(event) => self.pointer.take().map_or(Told::Nothing, Told::Move),
            // Most of what comes is nothing the pointer waits for. One of those
            // follows every motion on Wayland (`RequestResize`): the pointer
            // would never get to wait for its frame.
            _ => Told::Nothing,
        }
    }
}

/// Whether what `event` does may depend on where the pointer is.
fn acts_at_pointer(event: &Event) -> bool {
    matches!(
        event,
        Event::Mouse(
            mouse::Event::ButtonPressed(_)
                | mouse::Event::ButtonReleased(_)
                | mouse::Event::WheelScrolled { .. }
                | mouse::Event::Pinched { .. }
        ) | Event::Touch(touch::Event::FingerPressed { .. } | touch::Event::FingerLifted { .. })
            | Event::Keyboard(keyboard::Event::KeyPressed { .. } | keyboard::Event::KeyReleased { .. })
            | Event::Dnd(_)
    )
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Paced<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Pending>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Pending::default())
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

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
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
        let pending = tree.state.downcast_mut::<Pending>();
        let at = self.on_move.as_ref().and_then(|_| cursor.position_in(layout.bounds()));
        match (pending.tell(event, at, self.busy), &self.on_move) {
            (Told::Move(p), Some(on_move)) => shell.publish(on_move(p)),
            (Told::Move(_), None) | (Told::Nothing, _) => {}
            (Told::Step(now, pointer), _) => shell.publish((self.on_frame)(now, pointer)),
            (Told::Wait, _) => shell.request_redraw(),
        }
        self.content
            .as_widget_mut()
            .update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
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

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out)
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
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn frames_that_waver_move_by_whole_refreshes() {
        let period = 1.0 / 60.0;
        let t0 = Instant::now();
        let us = |us: u64| t0 + Duration::from_micros(us);
        let mut clock = FrameClock::default();
        // A refresh each, seen 0 to 4 ms late; then two missed; then on time.
        let seen = [0, 18_200, 33_400, 53_900, 66_700, 100_100, 116_800];
        let steps: Vec<f32> = seen.map(|t| clock.advance(us(t), period)).to_vec();
        let refreshes: Vec<i32> = steps.iter().map(|s| (s / period).round() as i32).collect();
        assert_eq!(refreshes, [1, 1, 1, 1, 1, 2, 1], "{steps:?}");
        assert!(steps.iter().all(|s| (s / period).fract().min(1.0 - (s / period).fract()) < 1e-3), "{steps:?}");
        assert_eq!(clock.advance(us(116_800), period), 0.0, "the same frame again");
    }

    #[test]
    fn a_display_faster_than_told_does_not_hurry_the_travel() {
        let t0 = Instant::now();
        for hz in [75.0f32, 120.0, 144.0, 240.0] {
            let mut clock = FrameClock::from(t0);
            let travelled: f32 =
                (1..=240).map(|n| clock.advance(t0 + Duration::from_secs_f32(n as f32 / hz), 1.0 / 60.0)).sum();
            let real = 240.0 / hz;
            assert!((travelled - real).abs() < 0.02, "{hz} Hz: {travelled} s in {real} s");
        }
    }

    #[test]
    fn the_spring_is_the_same_at_any_frame_rate() {
        let whole = critically_damped(1.0, 3.0, 22.0, 0.048);
        let mut steps = (1.0, 3.0);
        for _ in 0..12 {
            steps = critically_damped(steps.0, steps.1, 22.0, 0.004);
        }
        assert!((whole.0 - steps.0).abs() < 1e-4 && (whole.1 - steps.1).abs() < 1e-2);
    }

    fn redraw(at: Instant) -> Event {
        Event::Window(window::Event::RedrawRequested(at))
    }

    #[test]
    fn motion_is_told_once_a_frame_and_before_a_press() {
        let t0 = Instant::now();
        let at = |n: u64| t0 + Duration::from_millis(16 * n);
        let moved = Event::Mouse(mouse::Event::CursorMoved { position: Point::ORIGIN });
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let (a, b) = (Point::new(1.0, 2.0), Point::new(3.0, 4.0));
        let mut pending = Pending::default();
        // Two reports between frames: the last one, once.
        assert_eq!(pending.tell(&moved, Some(a), false), Told::Wait);
        assert_eq!(pending.tell(&moved, Some(b), false), Told::Wait);
        assert_eq!(pending.tell(&redraw(at(1)), Some(b), false), Told::Step(at(1), Some(b)));
        assert_eq!(pending.tell(&redraw(at(1)), Some(b), false), Told::Nothing);
        // A press finds the pointer where it is.
        assert_eq!(pending.tell(&moved, Some(a), false), Told::Wait);
        assert_eq!(pending.tell(&press, Some(a), false), Told::Move(a));
        assert_eq!(pending.tell(&redraw(at(2)), Some(a), false), Told::Nothing);
        // Out of it, whatever waited is gone.
        assert_eq!(pending.tell(&moved, Some(a), false), Told::Wait);
        assert_eq!(pending.tell(&moved, None, false), Told::Nothing);
        assert_eq!(pending.tell(&redraw(at(3)), None, false), Told::Nothing);
    }

    #[test]
    fn the_pointer_waits_for_its_frame_whatever_else_comes() {
        use cosmic::iced::core::event::{PlatformSpecific, wayland};
        let t0 = Instant::now();
        let moved = Event::Mouse(mouse::Event::CursorMoved { position: Point::ORIGIN });
        // What the runtime hands a Wayland window after its own events, each time.
        let resize = Event::PlatformSpecific(PlatformSpecific::Wayland(wayland::Event::RequestResize));
        let modifiers = Event::Keyboard(keyboard::Event::ModifiersChanged(Default::default()));
        let (a, b) = (Point::new(1.0, 2.0), Point::new(3.0, 4.0));
        let mut pending = Pending::default();
        for p in [a, b] {
            assert_eq!(pending.tell(&moved, Some(p), false), Told::Wait);
            assert_eq!(pending.tell(&resize, Some(p), false), Told::Nothing);
            assert_eq!(pending.tell(&modifiers, Some(p), false), Told::Nothing);
        }
        assert_eq!(pending.tell(&redraw(t0), Some(b), false), Told::Step(t0, Some(b)));
        assert_eq!(pending.tell(&resize, Some(b), false), Told::Nothing);
        // The wheel turns over what is under the pointer.
        assert_eq!(pending.tell(&moved, Some(a), false), Told::Wait);
        let wheel = Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 } });
        assert_eq!(pending.tell(&wheel, Some(a), false), Told::Move(a));
    }

    #[test]
    fn what_moves_takes_one_step_a_frame_and_rests() {
        let t0 = Instant::now();
        let at = |n: u64| t0 + Duration::from_millis(16 * n);
        let mut pending = Pending::default();
        for n in 1..4 {
            assert_eq!(pending.tell(&redraw(at(n)), None, true), Told::Step(at(n), None));
            // Asked again with the step taken: the next frame is wanted.
            assert_eq!(pending.tell(&redraw(at(n)), None, true), Told::Wait);
        }
        // The last step was the last one there is.
        assert_eq!(pending.tell(&redraw(at(4)), None, true), Told::Step(at(4), None));
        assert_eq!(pending.tell(&redraw(at(4)), None, false), Told::Nothing);
        // A frame at rest, in which something sets off: from the next one on.
        assert_eq!(pending.tell(&redraw(at(5)), None, false), Told::Nothing);
        assert_eq!(pending.tell(&redraw(at(5)), None, true), Told::Wait);
        assert_eq!(pending.tell(&redraw(at(6)), None, true), Told::Step(at(6), None));
    }
}
