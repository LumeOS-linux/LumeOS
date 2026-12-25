// SPDX-License-Identifier: GPL-3.0-or-later
//! One plate for the applets' cards, in the new look: from one applet to the
//! next the layer stays and its card goes over to its new place, as wide and
//! as tall as it is seen on the way, with the next one's content in it from
//! its first frame. No two cards are ever on screen, nor none, and the plate is
//! never see-through: its glass goes with its opacity, and half gone it showed
//! what is behind sharp (the owner, 23/12).
//!
//! The layer is as wide as any applet's card needs ([`room`]) and never moves
//! nor changes size while it is there. Its window belongs to one card at a time
//! (`Registry::take_over` hands it on), and what the card says is drawn by a
//! tree of its own for each opening ([`Plate::key`]): a row scrolled or a button
//! held in the one is nothing to the next.
//!
//! The content is laid out once, at the size it ends with, and cut to the plate
//! on the way. Its time and its curve are `[applets]`' of tuning.toml, as between
//! two layers ([`super::applet_morph`]).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::core::widget::Id;
use cosmic::iced::platform_specific::shell::commands::motion::Curve;
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector, touch, window};
use lume_ui::frame::on_grid;

use super::applet_morph::{Feel, progress};
use super::kit;
use crate::Look;

/// The layer's name. lume-comp takes any that ends so for a popup's.
pub const NAMESPACE: &str = "lume_applets_popover";

/// The left of the layer that a card at `card_x`, with `side` for its shadow,
/// opens on a screen `screen_w` wide, and its width: from there to the screen's
/// right end, and half the screen at least, for the others' cards. On a multiple
/// of 12, which is a whole pixel at every scale in use.
pub fn room(card_x: f32, side: f32, screen_w: f32) -> (f32, f32) {
    let left = ((card_x - side).min(screen_w * 0.5).max(0.0) / 12.0).floor() * 12.0;
    (left, (screen_w - left).max(1.0).ceil())
}

/// How far a square corner is out of a round one, of its radius.
const OUT_OF_ROUND: f32 = 0.3;
/// On its way until it is this close to its place, in logical pixels, and
/// slower than [`STILL`] per second.
const THERE: f32 = 0.2;
const STILL: f32 = 20.0;

/// Where the plate is seen and how fast it goes: its middle, its top, its width
/// and its height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seen {
    at: [f32; 4],
    speed: [f32; 4],
}

impl Seen {
    fn still(card: Rectangle) -> Self {
        Self { at: [card.x + card.width / 2.0, card.y, card.width, card.height], speed: [0.0; 4] }
    }

    fn card(&self) -> Rectangle {
        let [middle, y, width, height] = self.at;
        Rectangle { x: middle - width / 2.0, y, width: width.max(1.0), height: height.max(1.0) }
    }
}

/// The way of a plate to its place, as what is left of it.
#[derive(Debug, Clone, Copy)]
struct Way {
    from: Seen,
    /// What there was to go as it set off; the place may change meanwhile (a
    /// list came), and what is left stays.
    gap: Option<[f32; 4]>,
    secs: f32,
    curve: Curve,
}

impl Way {
    /// Where the plate that rests at `rest` is `t` seconds along, None once
    /// there.
    fn at(&self, gap: [f32; 4], rest: Seen, t: f32) -> Option<Seen> {
        let t = t.max(0.0);
        let mut seen = rest;
        let mut there = true;
        for i in 0..4 {
            let (left, speed) = if matches!(self.curve, Curve::Spring) {
                // Critically damped, as lume-comp's (`applet_morph::progress`),
                // and with the speed it came with.
                let w = 6.64 / self.secs;
                let b = self.from.speed[i] + w * gap[i];
                let e = (-w * t).exp();
                ((gap[i] + b * t) * e, (b - w * (gap[i] + b * t)) * e)
            } else {
                (gap[i] * (1.0 - progress(self.curve, t / self.secs)), 0.0)
            };
            there &= left.abs() < THERE && speed.abs() < STILL;
            seen.at[i] += left;
            seen.speed[i] = speed;
        }
        (!there).then_some(seen)
    }
}

/// The plate of one opening of an applet's card.
#[derive(Debug)]
pub struct Plate {
    /// The applet and which of its openings it is.
    key: (&'static str, u64),
    /// The layer's left on the screen.
    pub left: f32,
    /// The layer's size.
    pub layer: (u32, u32),
    /// Where the card rests in the layer, and how wide it is.
    corner: Point,
    width: f32,
    /// The tallest it may be: past that its content scrolls, or is cut.
    max_h: f32,
    way: Cell<Option<Way>>,
    start: Cell<Option<Instant>>,
    seen: Cell<Option<Seen>>,
    /// Its height at rest, as laid out last.
    height: Cell<f32>,
    /// The frame being made, and whether only the plate moved since the last.
    frame: Cell<Option<Instant>>,
    moved: Cell<bool>,
    /// The window's scale, known once drawn.
    scale: Cell<f32>,
}

impl Plate {
    /// At rest from its first frame.
    pub fn new(key: (&'static str, u64), left: f32, layer: (u32, u32), corner: Point, width: f32, max_h: f32) -> Self {
        Self {
            key,
            left,
            layer,
            corner,
            width,
            max_h: max_h.max(1.0),
            way: Cell::new(None),
            start: Cell::new(None),
            seen: Cell::new(None),
            height: Cell::new(0.0),
            frame: Cell::new(None),
            moved: Cell::new(false),
            scale: Cell::new(1.0),
        }
    }

    /// Whether a card at `card_x` of the screen, `width` wide and with `side`
    /// for its shadow, has its place in this one's layer.
    pub fn takes(&self, card_x: f32, width: f32, side: f32) -> bool {
        let x = card_x - self.left;
        x + 0.5 >= side.min(card_x) && x + width <= self.layer.0 as f32
    }

    /// The next card's, in the same layer: it comes from where this one is
    /// seen, with its speed. With no `feel` (no animations) it is in its place
    /// at once.
    pub fn next(&self, key: (&'static str, u64), corner: Point, width: f32, max_h: f32, feel: Option<&Feel>) -> Self {
        let next = Self::new(key, self.left, self.layer, corner, width, max_h);
        next.scale.set(self.scale.get());
        if let Some(feel) = feel
            && let Some(from) = self.seen.get()
        {
            next.way.set(Some(Way { from, gap: None, secs: feel.in_ms.max(1) as f32 / 1000.0, curve: feel.in_curve }));
        }
        next
    }

    /// The card at rest, its height as last laid out.
    pub fn rest(&self) -> Rectangle {
        Rectangle::new(self.corner, Size::new(self.width, self.height.get()))
    }

    pub fn moving(&self) -> bool {
        self.way.get().is_some()
    }

    /// Where the card, `height` tall at rest, is seen in the frame being made.
    fn step(&self, height: f32) -> Rectangle {
        self.height.set(height);
        let rest = Seen::still(self.rest());
        let seen = self.way.get().and_then(|mut way| {
            let gap = *way.gap.get_or_insert_with(|| std::array::from_fn(|i| way.from.at[i] - rest.at[i]));
            self.way.set(Some(way));
            // Not set off until its first frame: what it took to come up is not
            // time it was seen.
            let t = match (self.start.get(), self.frame.get()) {
                (Some(start), Some(now)) => now.saturating_duration_since(start).as_secs_f32(),
                _ => 0.0,
            };
            way.at(gap, rest, t)
        });
        if seen.is_none() {
            self.way.set(None);
        }
        let seen = seen.unwrap_or(rest);
        self.seen.set(Some(seen));
        seen.card()
    }

    /// A frame is asked for at `now`: whether the plate is somewhere else in it.
    /// Asked again for the same frame (the runtime does, after a layout), no.
    fn tick(&self, now: Instant) -> bool {
        if !self.moving() || self.frame.replace(Some(now)) == Some(now) {
            return false;
        }
        if self.start.get().is_none() {
            self.start.set(Some(now));
        }
        self.moved.set(true);
        true
    }
}

/// `content` on `plate`, whose card has corners of `radius` and the name `id`.
/// It fills its window.
pub fn plate<'a, M: 'a>(content: Element<'a, M>, plate: Rc<Plate>, radius: f32, look: &Look, id: Id) -> Element<'a, M> {
    let cut = Element::new(Cut { content, plate: Rc::clone(&plate), radius });
    Element::new(On { card: kit::card_frame(Length::Shrink, radius, look, cut), plate, id })
}

/// The window: the card where it is seen.
struct On<'a, M> {
    card: Element<'a, M>,
    plate: Rc<Plate>,
    id: Id,
}

impl<M> On<'_, M> {
    /// The pointer as the card has it: on the way, only where the plate is.
    fn over(&self, cursor: mouse::Cursor, card: Rectangle) -> mouse::Cursor {
        if self.plate.moving() && !cursor.is_over(card) { mouse::Cursor::Unavailable } else { cursor }
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for On<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<(&'static str, u64)>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(self.plate.key)
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.card)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        let of = tree.state.downcast_mut::<(&'static str, u64)>();
        if *of != self.plate.key {
            *of = self.plate.key;
            tree.children = vec![Tree::new(&self.card)];
            // What the last card's named widgets left for ones of their names.
            tree::NAMED.with(|named| named.borrow_mut().clear());
        }
        tree.diff_children(std::slice::from_mut(&mut self.card));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let card = self.card.as_widget_mut().layout(&mut tree.children[0], renderer, &limits.loose());
        self.plate.moved.set(false);
        let at = self.plate.seen.get().map_or(self.plate.corner, |s| s.card().position());
        layout::Node::with_children(limits.max(), vec![card.move_to(at)])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        // What takes the clicks is where it ends, from the first frame.
        let rest = self.plate.rest() + (layout.position() - Point::ORIGIN);
        operation.container(Some(&self.id), rest);
        let card = layout.children().next().unwrap();
        operation.traverse(&mut |operation| {
            self.card.as_widget_mut().operate(&mut tree.children[0], card, renderer, operation);
        });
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
        let card = layout.children().next().unwrap();
        // Put down where the plate has not come yet, a finger is on nothing.
        if let Event::Touch(touch::Event::FingerPressed { position, .. }) = event
            && self.plate.moving()
            && !card.bounds().contains(*position)
        {
            return;
        }
        let cursor = self.over(cursor, card.bounds());
        self.card.as_widget_mut().update(&mut tree.children[0], event, card, cursor, renderer, clipboard, shell, viewport);
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            // Its content moved something: it is laid out again, not only put
            // elsewhere.
            let same = !shell.is_layout_invalid();
            if self.plate.tick(*now) {
                self.plate.moved.set(same);
                shell.invalidate_layout();
            }
            if self.plate.moving() {
                shell.request_redraw();
            }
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
        let card = layout.children().next().unwrap();
        let cursor = self.over(cursor, card.bounds());
        self.card.as_widget().mouse_interaction(&tree.children[0], card, cursor, viewport, renderer)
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
        self.plate.scale.set(style.scale_factor as f32);
        let card = layout.children().next().unwrap();
        let cursor = self.over(cursor, card.bounds());
        self.card.as_widget().draw(&tree.children[0], renderer, theme, style, card, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let card = layout.children().next().unwrap();
        self.card.as_widget_mut().overlay(&mut tree.children[0], card, renderer, viewport, translation)
    }
}

/// What the card holds, at the size it ends with, cut to the plate.
struct Cut<'a, M> {
    content: Element<'a, M>,
    plate: Rc<Plate>,
    radius: f32,
}

/// The content as laid out last.
#[derive(Default)]
struct Laid(Option<layout::Node>);

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Cut<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Laid>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Laid::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.state.downcast_mut::<Laid>().0 = None;
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, _: &layout::Limits) -> layout::Node {
        let laid = tree.state.downcast_mut::<Laid>().0.take().filter(|_| self.plate.moved.get());
        let content = laid.unwrap_or_else(|| {
            let limits = layout::Limits::new(Size::ZERO, Size::new(self.plate.width, self.plate.max_h));
            self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &limits)
        });
        let seen = self.plate.step(content.size().height);
        if self.plate.moving() {
            tree.state.downcast_mut::<Laid>().0 = Some(content.clone());
        }
        // Its middle on the plate's, a whole number of pixels from its place:
        // its words are as sharp on the way, and none trembles.
        let rest = self.plate.corner.x;
        let off = seen.x + (seen.width - self.plate.width) / 2.0 - rest;
        let x = rest + on_grid(off, self.plate.scale.get()) - seen.x;
        layout::Node::with_children(seen.size(), vec![content.move_to(Point::new(x, 0.0))])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        let content = layout.children().next().unwrap();
        self.content.as_widget_mut().operate(&mut tree.children[0], content, renderer, operation);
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
        let content = layout.children().next().unwrap();
        self.content.as_widget_mut().update(&mut tree.children[0], event, content, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let content = layout.children().next().unwrap();
        self.content.as_widget().mouse_interaction(&tree.children[0], content, cursor, viewport, renderer)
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
        use cosmic::iced::advanced::Renderer as _;
        let content = layout.children().next().unwrap();
        let draw = |renderer: &mut cosmic::Renderer, viewport: &Rectangle| {
            self.content.as_widget().draw(&tree.children[0], renderer, theme, style, content, cursor, viewport);
        };
        let (card, whole) = (layout.bounds(), content.bounds());
        if !self.plate.moving() {
            draw(renderer, viewport);
            return;
        }
        // Where the plate cuts it, it stays out of the plate's round corners,
        // as far as there is something to cut.
        let most = self.radius * OUT_OF_ROUND;
        let side = ((whole.width - card.width) / 2.0).clamp(0.0, most);
        let foot = (whole.height - card.height).clamp(0.0, most);
        let cut = Rectangle {
            x: card.x + side,
            width: (card.width - 2.0 * side).max(0.0),
            height: (card.height - foot).max(0.0),
            ..card
        };
        if let Some(cut) = cut.intersection(viewport) {
            renderer.with_layer(cut, |renderer| draw(renderer, &cut));
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let content = layout.children().next().unwrap();
        self.content.as_widget_mut().overlay(&mut tree.children[0], content, renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::core::clipboard;
    use cosmic::iced::core::renderer::Headless;
    use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
    use cosmic::iced::Color;
    use cosmic::widget::{Space, button};
    use std::time::Duration;

    const LAYER: (u32, u32) = (1280, 900);
    const SIZE: Size = Size::new(1280.0, 900.0);

    fn feel() -> Feel {
        Feel { in_ms: 240, in_curve: Curve::Spring, ..Feel::default() }
    }

    /// Wi-Fi's place and Sound's: to the right, narrower and shorter.
    fn wifi() -> Rc<Plate> {
        Rc::new(Plate::new(("wifi", 1), 0.0, LAYER, Point::new(600.0, 8.0), 300.0, 800.0))
    }

    fn sound(wifi: &Plate, feel: Option<&Feel>) -> Rc<Plate> {
        Rc::new(wifi.next(("sound", 1), Point::new(900.0, 8.0), 280.0, 800.0, feel))
    }

    struct Screen {
        renderer: cosmic::Renderer,
        cache: Cache,
        now: Instant,
    }

    impl Screen {
        fn new() -> Self {
            let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
            let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
            Self { renderer, cache: Cache::new(), now: Instant::now() }
        }

        /// `say`'s button, `height` tall, on `plate`: a frame, then `events`
        /// with the pointer at `at`. What it said.
        fn show(&mut self, plate: &Rc<Plate>, height: f32, say: &'static str, at: Option<Point>, events: &[Event]) -> Vec<&'static str> {
            let button = button::custom(Space::new().width(Length::Fill).height(height))
                .padding(0)
                .width(Length::Fill)
                .on_press(say);
            let card = super::plate(button.into(), Rc::clone(plate), 24.0, &Look::current(), Id::new("card"));
            let mut said = Vec::new();
            let cache = std::mem::take(&mut self.cache);
            let mut ui = UserInterface::build(card, SIZE, cache, &mut self.renderer);
            let cursor = at.map_or(mouse::Cursor::Unavailable, mouse::Cursor::Available);
            let frame = [Event::Window(window::Event::RedrawRequested(self.now))];
            for events in [&frame[..], &frame[..], events] {
                let _ = ui.update(events, cursor, &mut self.renderer, &mut clipboard::Null, &mut said);
            }
            let style = renderer::Style { icon_color: Color::BLACK, text_color: Color::BLACK, scale_factor: 1.0 };
            ui.draw(&mut self.renderer, &cosmic::Theme::dark(), &style, cursor);
            self.cache = ui.into_cache();
            said
        }

        fn after(&mut self, ms: u64) -> &mut Self {
            self.now += Duration::from_millis(ms);
            self
        }
    }

    fn seen(plate: &Plate) -> Rectangle {
        plate.seen.get().unwrap().card()
    }

    const PRESS: Event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
    const LIFT: Event = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));

    #[test]
    fn the_layer_reaches_every_card_on_whole_pixels() {
        for screen_w in [1920.0, 2560.0, 2880.0] {
            for x in [20.0, 700.5, screen_w - 320.0] {
                let (left, width) = room(x, 40.0, screen_w);
                assert!(left <= (x - 40.0).max(0.0) && left <= screen_w * 0.5 && left >= 0.0);
                assert!(left + width >= screen_w && left + width < screen_w + 1.0);
                for scale in [1.25_f32, 4.0 / 3.0, 1.5, 1.75] {
                    assert!((left * scale - (left * scale).round()).abs() < 1e-2);
                }
            }
        }
    }

    /// It sets off from where the last card is seen and ends in its place, never
    /// further back, its height too.
    #[test]
    fn it_goes_from_where_the_last_one_is_seen() {
        let mut s = Screen::new();
        let one = wifi();
        s.show(&one, 500.0, "wifi", None, &[]);
        assert!(!one.moving());
        assert_eq!(seen(&one), Rectangle::new(Point::new(600.0, 8.0), Size::new(300.0, 500.0)));
        let two = sound(&one, Some(&feel()));
        s.show(&two, 300.0, "sound", None, &[]);
        assert_eq!(seen(&two), seen(&one), "its first frame: where the last one was");
        let mut last = seen(&two);
        for _ in 0..60 {
            s.after(16).show(&two, 300.0, "sound", None, &[]);
            let now = seen(&two);
            assert!(now.x >= last.x - 1e-3 && now.height <= last.height + 1e-3 && now.width <= last.width + 1e-3, "{last:?} {now:?}");
            last = now;
        }
        assert!(!two.moving());
        assert_eq!(last, Rectangle::new(Point::new(900.0, 8.0), Size::new(280.0, 300.0)));
    }

    /// Sent on halfway, it goes on from there, no slower at once.
    #[test]
    fn sent_elsewhere_it_goes_from_where_it_is() {
        let mut s = Screen::new();
        let one = wifi();
        s.show(&one, 500.0, "wifi", None, &[]);
        let two = sound(&one, Some(&feel()));
        s.show(&two, 300.0, "sound", None, &[]);
        s.after(60).show(&two, 300.0, "sound", None, &[]);
        let (at, speed) = (seen(&two), two.seen.get().unwrap().speed[0]);
        assert!(at.x > 610.0 && at.x < 890.0 && speed > 0.0, "{at:?} {speed}");
        let three = Rc::new(two.next(("cc", 1), Point::new(940.0, 6.0), 330.0, 800.0, Some(&feel())));
        s.show(&three, 700.0, "cc", None, &[]);
        assert!((seen(&three).x - at.x).abs() < 1e-2 && (seen(&three).height - at.height).abs() < 1e-2);
        assert!((three.seen.get().unwrap().speed[0] - speed).abs() < 1.0);
    }

    /// With no animations it is there at once.
    #[test]
    fn without_animations_it_is_in_its_place() {
        let mut s = Screen::new();
        let one = wifi();
        s.show(&one, 500.0, "wifi", None, &[]);
        let two = sound(&one, None);
        s.show(&two, 300.0, "sound", None, &[]);
        assert_eq!(seen(&two), Rectangle::new(Point::new(900.0, 8.0), Size::new(280.0, 300.0)));
        assert!(!two.moving());
    }

    /// Pressed on the one card and let go on the next, or on another opening of
    /// the same one, a button of neither is pressed.
    #[test]
    fn a_press_does_not_go_over_to_the_next_card() {
        let at = Some(Point::new(700.0, 100.0));
        for key in [("wifi", 1), ("wifi", 2), ("sound", 1)] {
            let mut s = Screen::new();
            let one = wifi();
            s.show(&one, 500.0, "one", at, &[]);
            assert!(s.show(&one, 500.0, "one", at, &[PRESS]).is_empty());
            let next = Rc::new(one.next(key, one.corner, 300.0, 800.0, None));
            let said = s.show(&next, 500.0, "next", at, &[LIFT]);
            assert_eq!(said.is_empty(), key != one.key, "{key:?}: {said:?}");
        }
    }

    /// On the way, a click where the plate has not come is on nothing, though
    /// the card will be there; and one where it is, is on it.
    #[test]
    fn a_click_is_only_where_the_plate_is_seen() {
        let mut s = Screen::new();
        let one = wifi();
        s.show(&one, 500.0, "wifi", None, &[]);
        let two = sound(&one, Some(&feel()));
        s.show(&two, 300.0, "sound", None, &[]);
        let (ahead, on) = (Point::new(1170.0, 100.0), Point::new(750.0, 100.0));
        assert!(s.show(&two, 300.0, "sound", Some(ahead), &[PRESS, LIFT]).is_empty());
        assert_eq!(s.show(&two, 300.0, "sound", Some(on), &[PRESS, LIFT]), ["sound"]);
        for _ in 0..60 {
            s.after(16).show(&two, 300.0, "sound", None, &[]);
        }
        assert_eq!(s.show(&two, 300.0, "sound", Some(ahead), &[PRESS, LIFT]), ["sound"]);
        assert!(s.show(&two, 300.0, "sound", Some(on), &[PRESS, LIFT]).is_empty());
    }

    /// Measured, it is where it ends from the first frame.
    #[test]
    fn it_is_measured_where_it_ends() {
        let mut s = Screen::new();
        let one = wifi();
        s.show(&one, 500.0, "wifi", None, &[]);
        let two = sound(&one, Some(&feel()));
        s.show(&two, 300.0, "sound", None, &[]);
        assert!(two.moving());
        assert_eq!(two.rest(), Rectangle::new(Point::new(900.0, 8.0), Size::new(280.0, 300.0)));
    }
}
