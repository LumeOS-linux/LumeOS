//! What the pages' live demonstrations are made of, so that they cost a
//! frame only while something in them moves, and nothing at rest:
//!
//! - [`Drawn`]: a canvas layer kept until what it shows changes. Scrolling a
//!   page draws the kept geometry; it is not built again on every frame.
//! - [`Run`] and [`Playhead`]: a demonstration steps by the display's
//!   refreshes (`lume_ui::pace::FrameClock`) inside the widget that shows it,
//!   and asks for the next frame only until it ends: no message and no new
//!   page view per frame, and no clock left running after.
//! - [`moving`]: content drawn with a pose that changes along a run (the
//!   switcher's entrance, its ring sliding over).
//! - [`miniature`]: content laid out at its real size and shown scaled down
//!   to the room it has, on whole pixels of the display where it can be.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse};
use cosmic::iced::widget::canvas::{self, Frame, Geometry};
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Transformation, Vector, window};
use lume_ui::pace::FrameClock;

/// A canvas layer that is tessellated again only when `key` (everything the
/// drawing reads) changes, or its size does.
pub struct Drawn<K> {
    cache: canvas::Cache<cosmic::Renderer>,
    key: RefCell<Option<K>>,
}

impl<K> Default for Drawn<K> {
    fn default() -> Self {
        Self { cache: canvas::Cache::new(), key: RefCell::new(None) }
    }
}

impl<K: PartialEq> Drawn<K> {
    pub fn draw(
        &self,
        renderer: &cosmic::Renderer,
        size: Size,
        key: K,
        draw: impl FnOnce(&mut Frame<cosmic::Renderer>),
    ) -> Geometry<cosmic::Renderer> {
        let changed = self.key.borrow().as_ref() != Some(&key);
        if changed {
            self.cache.clear();
            *self.key.borrow_mut() = Some(key);
        }
        self.cache.draw(renderer, size, draw)
    }
}

/// One play of a demonstration: `id` changes each time it starts over, and
/// it lasts `secs` (none: it is at its end, at rest).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Run {
    pub id: u64,
    pub secs: f32,
}

impl Run {
    /// Nothing playing: drawn as it ends.
    pub const REST: Run = Run { id: 0, secs: 0.0 };

    pub fn new(id: u64, ms: f32) -> Run {
        Run { id, secs: (ms / 1000.0).max(0.0) }
    }
}

/// Between two frames of a window out of sight (minimized, on another
/// desktop), as lume-comp paces it (`HIDDEN_THROTTLE`, 995 ms); a window in
/// sight gets one a refresh. Close to the pace: a window shown again while
/// a frame is asked for gets it at once, sooner than this.
const HIDDEN_GAP: Duration = Duration::from_millis(950);

/// How far a [`Run`] has gone, kept in the widget's own state (it survives
/// the page's views) and stepped by whole refreshes on each frame.
///
/// Out of sight it stops: when two frames in a row come a hidden window's
/// pace apart it asks for no more, and it goes on (from where it was) at the
/// window's next sign of life: its focus, the pointer, a frame it did not
/// ask for (the window shown again, or drawn for anything else). Its end is told only while the window has the focus or
/// the pointer, so a demonstration that plays again on its end (Motion's
/// Loop) waits, under another window, until it is looked at.
#[derive(Debug, Clone, Copy)]
pub struct Playhead {
    id: Option<u64>,
    clock: FrameClock,
    travelled: f32,
    told_end: bool,
    /// The last frame, and whether it came a hidden window's pace after the one before.
    last: Option<Instant>,
    slow: bool,
    hidden: bool,
    /// A frame asked for and not come yet.
    asked: bool,
    /// The window's focus, and the pointer over it (kept across runs).
    focused: bool,
    pointer: bool,
}

impl Default for Playhead {
    fn default() -> Self {
        Self {
            id: None,
            clock: FrameClock::default(),
            travelled: 0.0,
            told_end: false,
            last: None,
            slow: false,
            hidden: false,
            asked: false,
            focused: true,
            pointer: false,
        }
    }
}

impl Playhead {
    /// Takes `event` for `run`: a frame moves it on. True while the run wants
    /// the next frame.
    pub fn update(&mut self, run: Run, event: &Event) -> bool {
        if self.id != Some(run.id) {
            *self = Playhead { id: Some(run.id), focused: self.focused, pointer: self.pointer, ..Playhead::default() };
        }
        let woke = match event {
            Event::Window(window::Event::Focused) => {
                self.focused = true;
                true
            }
            Event::Window(window::Event::Unfocused) => {
                self.focused = false;
                false
            }
            Event::Mouse(mouse::Event::CursorEntered | mouse::Event::CursorMoved { .. }) => {
                self.pointer = true;
                true
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                self.pointer = false;
                false
            }
            Event::Window(window::Event::Resized(_) | window::Event::Opened { .. }) => true,
            _ => false,
        };
        if run.secs <= 0.0 {
            return false;
        }
        if woke {
            // In sight: what came slow before does not count.
            self.slow = false;
            self.last = None;
        }
        if let Event::Window(window::Event::RedrawRequested(now)) = event
            && self.travelled < run.secs
        {
            if !self.asked {
                // Not asked for: the window is drawn again, so it is in sight.
                self.slow = false;
                self.last = None;
            }
            let slow = self.last.is_some_and(|last| now.saturating_duration_since(last) >= HIDDEN_GAP);
            if slow && self.slow {
                // Out of sight: rest here, and start the clock over when back.
                self.hidden = true;
                self.slow = false;
                self.last = None;
                self.clock = FrameClock::default();
                self.asked = false;
                return false;
            }
            // A frame asked for by something else while out of sight: back.
            self.hidden = false;
            self.slow = slow;
            self.last = Some(*now);
            self.travelled += self.clock.step(*now);
        } else if woke && self.hidden {
            self.hidden = false;
        }
        let wants = !self.hidden && self.travelled < run.secs;
        if wants {
            self.asked = true;
        } else if matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            self.asked = false;
        }
        wants
    }

    /// Where `run` is, 0 to 1 (at rest, 1).
    pub fn t(&self, run: Run) -> f32 {
        if run.secs <= 0.0 {
            return 1.0;
        }
        if self.id != Some(run.id) {
            return 0.0;
        }
        (self.travelled / run.secs).clamp(0.0, 1.0)
    }

    /// True once: on the first event after `run` reached its end that finds
    /// the window looked at (its focus, or the pointer over it).
    pub fn ended(&mut self, run: Run) -> bool {
        if run.secs > 0.0
            && self.id == Some(run.id)
            && self.travelled >= run.secs
            && !self.told_end
            && (self.focused || self.pointer)
        {
            self.told_end = true;
            return true;
        }
        false
    }
}

/// How content is drawn at a point of a run: scaled about its center, moved,
/// and faded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub scale: f32,
    pub offset: Vector,
    pub opacity: f32,
}

impl Pose {
    pub const REST: Pose = Pose { scale: 1.0, offset: Vector::new(0.0, 0.0), opacity: 1.0 };
}

/// `content`, drawn with `pose(t)` while `run` plays (`t` from 0 to 1); the
/// frames are asked for by the widget itself, only until the run ends.
pub fn moving<'a, M: 'a>(content: impl Into<Element<'a, M>>, run: Run, pose: impl Fn(f32) -> Pose + 'a) -> Element<'a, M> {
    Element::new(Moving { content: content.into(), run, pose: Box::new(pose) })
}

struct Moving<'a, M> {
    content: Element<'a, M>,
    run: Run,
    pose: Box<dyn Fn(f32) -> Pose + 'a>,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Moving<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Playhead>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Playhead::default())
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
        if tree.state.downcast_mut::<Playhead>().update(self.run, event) {
            shell.request_redraw();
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
        let t = tree.state.downcast_ref::<Playhead>().t(self.run);
        let pose = if t >= 1.0 { Pose::REST } else { (self.pose)(t) };
        let child = &tree.children[0];
        if pose == Pose::REST {
            self.content.as_widget().draw(child, renderer, theme, style, layout, cursor, viewport);
            return;
        }
        if pose.opacity <= 0.005 {
            return;
        }
        let b = layout.bounds();
        let (cx, cy) = (b.x + b.width * 0.5, b.y + b.height * 0.5);
        let transform = Transformation::translate(pose.offset.x, pose.offset.y)
            * Transformation::translate(cx, cy)
            * Transformation::scale(pose.scale)
            * Transformation::translate(-cx, -cy);
        // What moves in may come from outside its place.
        let room = viewport.expand(40.0);
        let draw = |renderer: &mut cosmic::Renderer| {
            renderer.with_transformation(transform, |renderer| {
                self.content.as_widget().draw(child, renderer, theme, style, layout, cursor, &room);
            });
        };
        if pose.opacity >= 0.995 { draw(renderer) } else { renderer.with_opacity(pose.opacity, draw) }
    }
}

/// `content`, laid out at its own size and drawn scaled down to fit the room
/// it is given, centered there. Scaled to whole pixels of the display when
/// that costs little (at 1.5, a ⅔ miniature puts every pixel of the real
/// thing on one pixel of the screen).
pub fn miniature<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(Miniature { content: content.into(), scale: Cell::new(1.0) })
}

struct Miniature<'a, M> {
    content: Element<'a, M>,
    /// Set by `layout`.
    scale: Cell<f32>,
}

/// The miniature's scale for content of `size` in `room`, on a display of
/// `display` scale: it fits, it never grows, and when the scale on the
/// display falls just over a whole number of its pixels, it is that number.
pub fn fit_scale(size: Size, room: Size, display: f32) -> f32 {
    if size.width <= 0.0 || size.height <= 0.0 {
        return 1.0;
    }
    let k = (room.width / size.width).min(room.height / size.height).min(1.0);
    if k >= 1.0 {
        return 1.0;
    }
    let on_display = k * display;
    if on_display >= 1.0 && on_display.fract() < 0.2 {
        return on_display.floor() / display;
    }
    k
}

impl<M> Miniature<'_, M> {
    /// From the screen's point to the content's.
    fn inward(&self, layout: Layout<'_>, p: Point) -> Point {
        let o = layout.children().next().map_or(layout.bounds().position(), |c| c.bounds().position());
        let k = self.scale.get();
        Point::new(o.x + (p.x - o.x) / k, o.y + (p.y - o.y) / k)
    }

    fn cursor(&self, layout: Layout<'_>, cursor: mouse::Cursor) -> mouse::Cursor {
        match cursor {
            mouse::Cursor::Available(p) => mouse::Cursor::Available(self.inward(layout, p)),
            mouse::Cursor::Levitating(p) => mouse::Cursor::Levitating(self.inward(layout, p)),
            other => other,
        }
    }

    fn viewport(&self, layout: Layout<'_>, viewport: &Rectangle) -> Rectangle {
        let a = self.inward(layout, viewport.position());
        let k = self.scale.get();
        Rectangle::new(a, Size::new(viewport.width / k, viewport.height / k))
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Miniature<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let child = self.content.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            &layout::Limits::new(Size::ZERO, Size::new(f32::INFINITY, f32::INFINITY)),
        );
        let room = limits.max();
        let display = lume_ui::scroll::display_scale();
        let k = fit_scale(child.size(), room, display);
        self.scale.set(k);
        // Centered, on a whole pixel of the display.
        let snap = |v: f32| (v * display).round() / display;
        let at = Point::new(
            snap((room.width - child.size().width * k) * 0.5).max(0.0),
            snap((room.height - child.size().height * k) * 0.5).max(0.0),
        );
        layout::Node::with_children(room, vec![child.move_to(at)])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        if let Some(child) = layout.children().next() {
            self.content.as_widget_mut().operate(&mut tree.children[0], child, renderer, operation);
        }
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
        let Some(child) = layout.children().next() else { return };
        let cursor = if cursor.is_over(layout.bounds()) { self.cursor(layout, cursor) } else { cursor.levitate() };
        let viewport = self.viewport(layout, viewport);
        self.content
            .as_widget_mut()
            .update(&mut tree.children[0], event, child, cursor, renderer, clipboard, shell, &viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let Some(child) = layout.children().next() else { return mouse::Interaction::default() };
        if !cursor.is_over(layout.bounds()) {
            return mouse::Interaction::default();
        }
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            child,
            self.cursor(layout, cursor),
            &self.viewport(layout, viewport),
            renderer,
        )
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
        let Some(child) = layout.children().next() else { return };
        let k = self.scale.get();
        let o = child.bounds().position();
        let cursor = if cursor.is_over(layout.bounds()) { self.cursor(layout, cursor) } else { mouse::Cursor::Unavailable };
        let inner = self.viewport(layout, viewport);
        if (k - 1.0).abs() < 1e-4 {
            self.content.as_widget().draw(&tree.children[0], renderer, theme, style, child, cursor, viewport);
            return;
        }
        let transform = Transformation::translate(o.x, o.y) * Transformation::scale(k) * Transformation::translate(-o.x, -o.y);
        renderer.with_transformation(transform, |renderer| {
            self.content.as_widget().draw(&tree.children[0], renderer, theme, style, child, cursor, &inner);
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn frame(at: Instant) -> Event {
        Event::Window(window::Event::RedrawRequested(at))
    }

    #[test]
    fn a_run_steps_by_frames_asks_until_its_end_and_tells_it_once() {
        let t0 = Instant::now();
        let run = Run::new(7, 100.0);
        let mut head = Playhead::default();
        let mut asked = 0;
        for n in 0..12 {
            if head.update(run, &frame(t0 + Duration::from_micros(16_667 * n))) {
                asked += 1;
            }
        }
        // 100 ms at 60 Hz: six refreshes, then nothing more is asked for.
        assert_eq!(asked, 5, "{head:?}");
        assert_eq!(head.t(run), 1.0);
        assert!(head.ended(run));
        assert!(!head.ended(run), "told once");
        // Started again: from the top.
        let again = Run::new(8, 100.0);
        head.update(again, &Event::Mouse(mouse::Event::CursorLeft));
        assert_eq!(head.t(again), 0.0);
        assert!(!head.ended(again));
    }

    /// Hidden (lume-comp paces it to a frame a second), a run stops asking
    /// after the second slow frame, and goes on from where it was when the
    /// window is back. Before: it asked on, a frame a second, to its end.
    #[test]
    fn out_of_sight_a_run_stops_and_goes_on_when_back() {
        let t0 = Instant::now();
        let run = Run::new(3, 1000.0);
        let mut head = Playhead::default();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        assert!(head.update(run, &frame(ms(0))));
        assert!(head.update(run, &frame(ms(17))));
        let before = head.t(run);
        // Minimized: the next frames come 995 ms apart.
        assert!(head.update(run, &frame(ms(1012))), "one slow frame may be a hiccup");
        assert!(!head.update(run, &frame(ms(2007))), "two: out of sight, ask for nothing");
        assert!(!head.update(run, &Event::Mouse(mouse::Event::CursorLeft)));
        let held = head.t(run);
        assert!(held > before && held < 1.0);
        // Back: focused again, it asks, and goes on by a refresh, not by the time away.
        assert!(head.update(run, &Event::Window(window::Event::Focused)));
        assert!(head.update(run, &frame(ms(9000))));
        assert!(head.t(run) - held < 0.02, "{} after {held}", head.t(run));
    }

    /// Shown again while a frame is asked for, the window gets it at once:
    /// sooner than the hidden pace, so it goes on. Before: a frame 700 ms or
    /// more after a slow one was taken for the second hidden frame, and the
    /// run slept on, restored, until the window was focused.
    #[test]
    fn restored_while_asking_it_goes_on() {
        let t0 = Instant::now();
        let run = Run::new(6, 3000.0);
        let mut head = Playhead::default();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        assert!(head.update(run, &frame(ms(0))));
        assert!(head.update(run, &frame(ms(1000))), "one slow frame");
        // Restored 800 ms later: the frame asked for comes at once.
        assert!(head.update(run, &frame(ms(1800))));
        assert!(head.update(run, &frame(ms(1817))));
        // Hidden again, then drawn again unasked (shown): it goes on.
        assert!(head.update(run, &frame(ms(2812))));
        assert!(!head.update(run, &frame(ms(3807))), "two slow frames: out of sight");
        assert!(head.update(run, &frame(ms(9000))), "a frame it did not ask for: shown again");
        assert!(head.update(run, &frame(ms(9017))));
    }

    /// The focus or the pointer coming back wipes a slow frame: the next one
    /// is not the second.
    #[test]
    fn a_sign_of_life_wipes_a_slow_frame() {
        let t0 = Instant::now();
        let run = Run::new(8, 3000.0);
        let mut head = Playhead::default();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        assert!(head.update(run, &frame(ms(0))));
        assert!(head.update(run, &frame(ms(1000))));
        assert!(head.update(run, &Event::Window(window::Event::Focused)));
        assert!(head.update(run, &frame(ms(2000))), "after the focus, a slow frame is the first");
    }

    /// Its end is told while the window is looked at, and held while it is not.
    #[test]
    fn the_end_waits_for_the_window_to_be_looked_at() {
        let t0 = Instant::now();
        let run = Run::new(4, 50.0);
        let mut head = Playhead::default();
        head.update(run, &Event::Window(window::Event::Unfocused));
        for n in 0..6 {
            head.update(run, &frame(t0 + Duration::from_micros(16_667 * n)));
        }
        assert_eq!(head.t(run), 1.0);
        assert!(!head.ended(run), "covered: the loop waits");
        head.update(run, &Event::Mouse(mouse::Event::CursorEntered));
        assert!(head.ended(run), "the pointer over it");
        // A new run keeps what it knew of the window.
        let next = Run::new(5, 50.0);
        head.update(next, &Event::Mouse(mouse::Event::CursorLeft));
        for n in 0..6 {
            head.update(next, &frame(t0 + Duration::from_micros(16_667 * (n + 10))));
        }
        assert!(!head.ended(next));
        head.update(next, &Event::Window(window::Event::Focused));
        assert!(head.ended(next));
    }

    #[test]
    fn at_rest_nothing_is_asked_for() {
        let mut head = Playhead::default();
        assert!(!head.update(Run::REST, &frame(Instant::now())));
        assert_eq!(head.t(Run::REST), 1.0);
        assert!(!head.ended(Run::REST));
    }

    #[test]
    fn a_miniature_fits_and_lands_on_whole_display_pixels_when_cheap() {
        let size = Size::new(900.0, 329.0);
        let room = Size::new(606.0, 262.0);
        // 0.673 at 1.5 is 1.01 display pixels per pixel: one.
        assert!((fit_scale(size, room, 1.5) - 1.0 / 1.5).abs() < 1e-6);
        // At 1 it just fits.
        assert!((fit_scale(size, room, 1.0) - 606.0 / 900.0).abs() < 1e-6);
        // Far from a whole number: as it fits.
        let k = fit_scale(Size::new(622.0, 221.0), Size::new(606.0, 262.0), 1.5);
        assert!((k - 606.0 / 622.0).abs() < 1e-6);
        // Never grows.
        assert_eq!(fit_scale(Size::new(100.0, 100.0), room, 1.5), 1.0);
    }
}
