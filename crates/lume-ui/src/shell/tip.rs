//! The name of what is only an icon, by it: after a while under the pointer or
//! with the keyboard on it, and at once on the next one. A click, a key and
//! the pointer going away take it off. libcosmic's own waits every time, never
//! hears the keyboard and may cover what it is of.

use std::cell::Cell;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector, keyboard, touch};

use crate::shell::focus;

thread_local! {
    /// How many tips are out, and when the last one went.
    static OUT: Cell<usize> = const { Cell::new(0) };
    static WENT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// What the tips asked for now are in ([`Banded`]).
    static BAND: Cell<Option<Band>> = const { Cell::new(None) };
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

/// The room across that a tip keeps to, under or over what it is of: of a
/// [`Banded`], in the window.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Band {
    x: f32,
    width: f32,
}

/// Where a tip of `tip` goes by `of` in a window of `seen`, within `band` where
/// there is one: under it, over it, or at its side; nowhere, rather than on it.
fn place(of: Rectangle, tip: Size, gap: f32, seen: Size, band: Option<Band>) -> Option<Point> {
    let within = |at: f32, long: f32, end: f32| at.min(end - long).max(0.0);
    if tip.width > seen.width || tip.height > seen.height {
        return None;
    }
    let middle = of.x + (of.width - tip.width) / 2.0;
    let middle = band.map_or(middle, |band| middle.min(band.x + band.width - tip.width).max(band.x));
    let x = within(middle, tip.width, seen.width);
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
    /// The tip in more lines, for where the one has not room enough in a
    /// [`Banded`]. Without it, it is not kept to that.
    pub(crate) tall: Option<Element<'a, M>>,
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
        [&self.content, &self.tip].into_iter().chain(&self.tall).map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        let mut parts = vec![self.content.as_widget_mut(), self.tip.as_widget_mut()];
        parts.extend(self.tall.as_mut().map(Element::as_widget_mut));
        tree.diff_children(&mut parts);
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
        let [content, tip, tall @ ..] = &mut tree.children[..] else { return None };
        let own = self.content.as_widget_mut().overlay(content, layout, renderer, viewport, translation);
        // A menu it opened has the place.
        if own.is_some() || !out {
            return own;
        }
        let of = layout.bounds() + translation;
        let within = match (BAND.get(), &mut self.tall, tall) {
            (Some(band), Some(tall), [tree]) => Some((band, tall, tree)),
            _ => None,
        };
        Some(overlay::Element::new(Box::new(Shown { tip: &mut self.tip, tree: tip, within, is_tall: false, of, gap: self.gap })))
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

/// What the tips of `content` made by [`focus::tip_within`] keep to, across.
/// Made by [`focus::band`].
pub(crate) struct Banded<'a, M>(pub(crate) Element<'a, M>);

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Banded<'_, M> {
    fn tag(&self) -> tree::Tag {
        self.0.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.0.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.0.as_widget().children()
    }

    fn diff(&mut self, tree: &mut Tree) {
        self.0.as_widget_mut().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.0.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.0.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.0.as_widget_mut().operate(tree, layout, renderer, operation);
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
        self.0.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.0.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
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
        self.0.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let own = layout.bounds() + translation;
        // For as long as they are asked, and no more.
        let around = BAND.replace(Some(Band { x: own.x, width: own.width }));
        let out = self.0.as_widget_mut().overlay(tree, layout, renderer, viewport, translation);
        BAND.set(around);
        out
    }

    fn drag_destinations(&self, tree: &Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, dnd_rectangles: &mut DndDestinationRectangles) {
        self.0.as_widget().drag_destinations(tree, layout, renderer, dnd_rectangles);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.0.as_widget().a11y_nodes(layout, tree, cursor)
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.0.as_widget().a11y_covers(layout, tree, out)
    }

    fn id(&self) -> Option<Id> {
        self.0.as_widget().id()
    }

    fn set_id(&mut self, id: Id) {
        self.0.as_widget_mut().set_id(id);
    }
}

struct Shown<'a, 'b, M> {
    tip: &'b mut Element<'a, M>,
    tree: &'b mut Tree,
    within: Option<(Band, &'b mut Element<'a, M>, &'b mut Tree)>,
    /// The one in more lines is out.
    is_tall: bool,
    of: Rectangle,
    gap: f32,
}

impl<M> overlay::Overlay<M, cosmic::Theme, cosmic::Renderer> for Shown<'_, '_, M> {
    fn is_tip(&self) -> bool {
        true
    }

    fn layout(&mut self, renderer: &cosmic::Renderer, bounds: Size) -> layout::Node {
        let mut tip = self.tip.as_widget_mut().layout(self.tree, renderer, &layout::Limits::new(Size::ZERO, Size::INFINITE));
        self.is_tall = false;
        if let Some((band, tall, tree)) = &mut self.within
            && tip.size().width > band.width
        {
            tip = tall.as_widget_mut().layout(tree, renderer, &layout::Limits::new(Size::ZERO, Size::new(band.width, f32::INFINITY)));
            self.is_tall = true;
        }
        match place(self.of, tip.size(), self.gap, bounds, self.within.as_ref().map(|(band, ..)| *band)) {
            Some(at) => tip.move_to(at),
            None => layout::Node::new(Size::ZERO),
        }
    }

    fn draw(&self, renderer: &mut cosmic::Renderer, theme: &cosmic::Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor) {
        let (tip, tree): (&Element<'_, M>, &Tree) = match &self.within {
            Some((_, tall, tree)) if self.is_tall => (tall, tree),
            _ => (self.tip, self.tree),
        };
        if layout.bounds().width > 0.0 {
            tip.as_widget().draw(tree, renderer, theme, style, layout, cursor, &Rectangle::with_size(Size::INFINITE));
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
        assert_eq!(place(of(100.0, 100.0), tip, 6.0, seen, None), Some(Point::new(85.0, 136.0)));
        assert_eq!(place(of(100.0, 265.0), tip, 6.0, seen, None), Some(Point::new(85.0, 235.0)), "at the end of the screen, over it");
        assert_eq!(place(of(2.0, 100.0), tip, 6.0, seen, None), Some(Point::new(0.0, 136.0)));
        assert_eq!(place(of(368.0, 100.0), tip, 6.0, seen, None), Some(Point::new(340.0, 136.0)));
        // A window as low as a bar: at its side, or nowhere.
        assert_eq!(place(of(2.0, 2.0), tip, 6.0, Size::new(400.0, 34.0), None), Some(Point::new(38.0, 5.0)));
        assert_eq!(place(of(368.0, 2.0), tip, 6.0, Size::new(400.0, 34.0), None), Some(Point::new(302.0, 5.0)));
        assert_eq!(place(of(2.0, 2.0), tip, 6.0, Size::new(80.0, 34.0), None), None);
    }

    #[test]
    fn it_keeps_to_its_band() {
        let (seen, of) = (Size::new(900.0, 600.0), Rectangle { x: 300.0, y: 100.0, width: 200.0, height: 20.0 });
        // A card from 250 to 850.
        let band = Some(Band { x: 250.0, width: 600.0 });
        let at = |w: f32, band| place(of, Size::new(w, 24.0), 6.0, seen, band).map(|at| at.x);
        assert_eq!(at(120.0, band), at(120.0, None), "one that fits is where it was");
        assert_eq!((at(400.0, None), at(400.0, band)), (Some(200.0), Some(250.0)), "not further left than the band");
        assert_eq!(at(600.0, band), Some(250.0), "as wide as it, from its edge");
        assert_eq!(at(120.0, Some(Band { x: 50.0, width: 300.0 })), Some(230.0), "nor further right");
    }

    /// Where the tip of `name` is, of something from 300 to 500 across in a card
    /// from 250 to 570, which it is `kept` to.
    fn shown(name: &str, kept: bool) -> Rectangle {
        use cosmic::iced::advanced::renderer::Headless;
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        let p = crate::palette::Palette::of(&set, true, cosmic::iced::Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, true);
        let of = focus::tip_within(cosmic::widget::Space::new().width(200).height(20), name.to_string(), p);
        let card: Element<'_, ()> = cosmic::widget::container(of).padding([0.0, 70.0, 0.0, 50.0]).into();
        let mut card = if kept { focus::band(card) } else { card };
        let mut tree = Tree::new(&card);
        let seen = Size::new(900.0, 600.0);
        // Scrolled by 40: it is seen that much further up than it is laid out.
        let by = Vector::new(0.0, -40.0);
        let node = card.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, seen)).move_to(Point::new(250.0, 100.0));
        assert_eq!(node.bounds().width, 320.0);
        // Another one is out: this one does not wait.
        let _warm = Out::new();
        let at = Point::new(310.0, 110.0);
        let (all, mut said) = (Rectangle::with_size(seen), Vec::new());
        let moved = Event::Mouse(mouse::Event::CursorMoved { position: at });
        let (cursor, mut shell) = (mouse::Cursor::Available(at), Shell::new(&mut said));
        card.as_widget_mut().update(&mut tree, &moved, Layout::new(&node), cursor, &renderer, &mut cosmic::iced::advanced::clipboard::Null, &mut shell, &all);
        let mut out = card.as_widget_mut().overlay(&mut tree, Layout::new(&node), &renderer, &all, by).expect("the tip");
        assert_eq!(BAND.get(), None, "another card's tips are not kept to this one");
        out.as_overlay_mut().layout(&renderer, seen).bounds()
    }

    #[test]
    fn a_long_name_goes_on_two_lines_as_wide_as_its_card_and_no_more() {
        let line = crate::text::Style::Readout.line_height();
        for name in ["Speakers", "The Living Room"] {
            assert_eq!(shown(name, true), shown(name, false), "{name}: nothing is other");
        }
        let one = shown("Speakers", false);
        let words = "Built-in Audio Analog Stereo Speakers of the Living Room, ";
        for (name, what) in [(words.to_string(), "words"), ("x9".repeat(28), "no space"), (words.repeat(9), "nine times that")] {
            // On one line, one wider than the window is nowhere.
            let alone = shown(&name, false).width;
            assert!(if what == "nine times that" { alone == 0.0 } else { alone > 320.0 }, "{what}: of no use to the test, {alone}");
            let at = shown(&name, true);
            assert!((at.height - one.height - line).abs() < 1.0, "{what}: {at:?}, one line is {one:?}, each {line}");
            assert!(at.x >= 250.0 && at.x + at.width <= 570.5, "{what}: {at:?}");
            assert_eq!(at.y, one.y, "{what}");
        }
        assert!(shown(&words.repeat(9), true).width > 300.0, "cut, it is as wide as it may be");
    }
}
