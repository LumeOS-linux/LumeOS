//! The name of what is only an icon, by it: after a while under the pointer or
//! with the keyboard on it, and at once on the next one. A click, a key and
//! the pointer going away take it off. libcosmic's own waits every time, never
//! hears the keyboard and may cover what it is of.

use std::cell::Cell;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector, keyboard, touch};

use crate::shell::focus;

thread_local! {
    /// How many tips are out, and when the last one went.
    static OUT: Cell<usize> = const { Cell::new(0) };
    static WENT: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// A tip that is out. Counted, for it may go with its button.
#[derive(Debug)]
struct Out;

impl Out {
    fn new() -> Self {
        OUT.set(OUT.get() + 1);
        Self
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        OUT.set(OUT.get().saturating_sub(1));
        WENT.set(Some(Instant::now()));
    }
}

/// Whether the pointer comes from another one's.
fn warm(now: Instant, within: Duration) -> bool {
    OUT.get() > 0 || WENT.get().is_some_and(|went| now.saturating_duration_since(went) < within)
}

#[derive(Debug, Default)]
struct Wait {
    over: bool,
    focused: bool,
    since: Option<Instant>,
    out: Option<Out>,
}

impl Wait {
    /// What an event leaves: `broke` for a click or a key. The time to look
    /// again, while it waits.
    fn step(&mut self, over: bool, focused: bool, broke: bool, now: Instant, delay: Duration) -> Option<Instant> {
        let came = focused && !self.focused;
        let entered = over && !self.over;
        let left = self.over && !over;
        (self.over, self.focused) = (over, focused);
        // The key that brings the keyboard here is not one typed on it.
        if came || (entered && !broke) {
            if self.out.is_none() {
                self.since = Some(now);
                if entered && warm(now, delay) {
                    self.out = Some(Out::new());
                }
            }
        } else if broke {
            self.since = None;
            if self.out.take().is_some() {
                // Not a pass from one to the next.
                WENT.set(None);
            }
        } else if left || !(over || focused) {
            self.since = None;
            self.out = None;
        }
        let at = self.since? + delay;
        if self.out.is_some() {
            return None;
        }
        if now < at {
            return Some(at);
        }
        self.out = Some(Out::new());
        None
    }
}

/// Where a tip of `tip` goes by `of` in a window of `seen`: under it, over
/// it, or at its side; nowhere, rather than on it.
fn place(of: Rectangle, tip: Size, gap: f32, seen: Size) -> Option<Point> {
    let within = |at: f32, long: f32, end: f32| at.min(end - long).max(0.0);
    if tip.width > seen.width || tip.height > seen.height {
        return None;
    }
    let x = within(of.x + (of.width - tip.width) / 2.0, tip.width, seen.width);
    let y = within(of.y + (of.height - tip.height) / 2.0, tip.height, seen.height);
    let (under, above) = (of.y + of.height + gap, of.y - gap - tip.height);
    let (right, left) = (of.x + of.width + gap, of.x - gap - tip.width);
    if under + tip.height <= seen.height {
        Some(Point::new(x, under))
    } else if above >= 0.0 {
        Some(Point::new(x, above))
    } else if right + tip.width <= seen.width {
        Some(Point::new(right, y))
    } else if left >= 0.0 {
        Some(Point::new(left, y))
    } else {
        None
    }
}

/// `tip` by `content`. Made by [`focus::tip`].
pub(crate) struct Tip<'a, M> {
    pub(crate) content: Element<'a, M>,
    pub(crate) tip: Element<'a, M>,
    pub(crate) gap: f32,
    pub(crate) delay: Duration,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Tip<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Wait>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Wait::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content), Tree::new(&self.tip)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut [self.content.as_widget_mut(), self.tip.as_widget_mut()]);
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
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        let broke = matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(_) | mouse::Event::WheelScrolled { .. })
                | Event::Touch(touch::Event::FingerPressed { .. })
                | Event::Keyboard(keyboard::Event::KeyPressed { .. })
        );
        let over = cursor.position_over(layout.bounds()).is_some_and(|at| viewport.contains(at));
        let focused = focus::has_keyboard(&mut self.content, &mut tree.children[0], layout, renderer);
        let wait = tree.state.downcast_mut::<Wait>();
        let was = wait.out.is_some();
        if let Some(at) = wait.step(over, focused, broke, Instant::now(), self.delay) {
            shell.request_redraw_at(at);
        }
        if was != wait.out.is_some() {
            shell.invalidate_layout();
            shell.request_redraw();
        }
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
        let out = tree.state.downcast_ref::<Wait>().out.is_some();
        let [content, tip] = &mut tree.children[..] else { return None };
        let own = self.content.as_widget_mut().overlay(content, layout, renderer, viewport, translation);
        // A menu it opened has the place.
        if own.is_some() || !out {
            return own;
        }
        let of = layout.bounds() + translation;
        Some(overlay::Element::new(Box::new(Shown { tip: &mut self.tip, tree: tip, of, gap: self.gap })))
    }

    fn drag_destinations(&self, tree: &Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, dnd_rectangles: &mut DndDestinationRectangles) {
        self.content.as_widget().drag_destinations(&tree.children[0], layout, renderer, dnd_rectangles);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }
}

struct Shown<'a, 'b, M> {
    tip: &'b mut Element<'a, M>,
    tree: &'b mut Tree,
    of: Rectangle,
    gap: f32,
}

impl<M> overlay::Overlay<M, cosmic::Theme, cosmic::Renderer> for Shown<'_, '_, M> {
    fn layout(&mut self, renderer: &cosmic::Renderer, bounds: Size) -> layout::Node {
        let tip = self.tip.as_widget_mut().layout(self.tree, renderer, &layout::Limits::new(Size::ZERO, Size::INFINITE));
        match place(self.of, tip.size(), self.gap, bounds) {
            Some(at) => tip.move_to(at),
            None => layout::Node::new(Size::ZERO),
        }
    }

    fn draw(&self, renderer: &mut cosmic::Renderer, theme: &cosmic::Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor) {
        if layout.bounds().width > 0.0 {
            self.tip.as_widget().draw(self.tree, renderer, theme, style, layout, cursor, &Rectangle::with_size(Size::INFINITE));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELAY: Duration = Duration::from_millis(500);

    fn after(from: Instant, ms: u64) -> Instant {
        from + Duration::from_millis(ms)
    }

    #[test]
    fn the_first_waits_and_the_next_does_not() {
        let t = Instant::now();
        let (mut a, mut b) = (Wait::default(), Wait::default());
        assert_eq!(a.step(true, false, false, t, DELAY), Some(after(t, 500)));
        assert!(a.out.is_none());
        a.step(true, false, false, after(t, 500), DELAY);
        assert!(a.out.is_some());
        // The one before in the row hears of the pointer first, or last.
        b.step(true, false, false, after(t, 600), DELAY);
        assert!(b.out.is_some());
        a.step(false, false, false, after(t, 600), DELAY);
        assert!(a.out.is_none());
        let mut c = Wait::default();
        b.step(false, false, false, after(t, 700), DELAY);
        c.step(true, false, false, Instant::now(), DELAY);
        assert!(c.out.is_some());
        // Long after, it waits again.
        c.step(false, false, false, after(t, 800), DELAY);
        a.step(true, false, false, Instant::now() + 3 * DELAY, DELAY);
        assert!(a.out.is_none());
    }

    #[test]
    fn a_click_and_a_key_take_it_off_until_the_pointer_comes_back() {
        let t = Instant::now();
        let mut a = Wait::default();
        a.step(true, false, false, t, DELAY);
        a.step(true, false, false, after(t, 500), DELAY);
        assert!(a.out.is_some());
        a.step(true, false, true, after(t, 600), DELAY);
        assert!(a.out.is_none());
        assert_eq!(a.step(true, false, false, after(t, 5000), DELAY), None);
        assert!(a.out.is_none());
        a.step(false, false, false, after(t, 5100), DELAY);
        assert!(a.step(true, false, false, after(t, 9000), DELAY).is_some());
        // Before it is out too.
        assert_eq!(a.step(true, false, true, after(t, 9100), DELAY), None);
    }

    #[test]
    fn the_keyboard_brings_it_too() {
        let t = Instant::now();
        let mut a = Wait::default();
        // By Tab, which is a key.
        assert!(a.step(false, true, true, t, DELAY).is_some());
        a.step(false, true, false, after(t, 500), DELAY);
        assert!(a.out.is_some());
        a.step(false, false, false, after(t, 600), DELAY);
        assert!(a.out.is_none());
    }

    #[test]
    fn it_never_covers_its_button() {
        let (tip, seen) = (Size::new(60.0, 24.0), Size::new(400.0, 300.0));
        let of = |x: f32, y: f32| Rectangle { x, y, width: 30.0, height: 30.0 };
        assert_eq!(place(of(100.0, 100.0), tip, 6.0, seen), Some(Point::new(85.0, 136.0)));
        assert_eq!(place(of(100.0, 265.0), tip, 6.0, seen), Some(Point::new(85.0, 235.0)), "at the end of the screen, over it");
        assert_eq!(place(of(2.0, 100.0), tip, 6.0, seen), Some(Point::new(0.0, 136.0)));
        assert_eq!(place(of(368.0, 100.0), tip, 6.0, seen), Some(Point::new(340.0, 136.0)));
        // A window as low as a bar: at its side, or nowhere.
        assert_eq!(place(of(2.0, 2.0), tip, 6.0, Size::new(400.0, 34.0)), Some(Point::new(38.0, 5.0)));
        assert_eq!(place(of(368.0, 2.0), tip, 6.0, Size::new(400.0, 34.0)), Some(Point::new(302.0, 5.0)));
        assert_eq!(place(of(2.0, 2.0), tip, 6.0, Size::new(80.0, 34.0)), None);
    }
}
