//! What has the keyboard: its ring, one for every program, and the name of
//! what is only an icon. A program's own button takes both in [`named`], and
//! one that says what it is, [`ring`]; neither copies a measure.
//!
//! In `hoje` nothing here is drawn: the buttons keep the outline they had.

use std::borrow::Cow;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::operation::Focusable;
use cosmic::iced::advanced::widget::operation::focusable::unfocus;
use cosmic::iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Renderer as _, Shell, mouse, overlay, renderer};
use cosmic::iced::border::Radius;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Border, Color, Event, Length, Pixels, Rectangle, Shadow, Size, Vector};
use cosmic::widget::{self, container};

use crate::palette::{Palette, Place};
use crate::shell::sheet;
use crate::shell::tip::{Banded, Tip};
use crate::text::{self, Style};
use crate::tokens;

/// `content` with the ring round it while something of it has the keyboard.
/// `radius` is the corner of what is seen. A click never gives a button the
/// keyboard, so the ring is not drawn for one.
pub fn ring<'a, M: 'a>(content: impl Into<Element<'a, M>>, radius: impl Into<Radius>, p: &Palette) -> Ring<'a, M> {
    Ring {
        content: content.into(),
        radius: radius.into(),
        gap: tokens::now().control.focus_gap,
        width: tokens::now().control.focus_w,
        ink: p.focus_ink(),
        inner: p.focus_ink(),
        inside: false,
        marked: false,
        on: p.nevoa,
    }
}

/// See [`ring`].
#[allow(missing_debug_implementations)]
pub struct Ring<'a, M> {
    content: Element<'a, M>,
    radius: Radius,
    gap: f32,
    width: f32,
    ink: Color,
    inner: Color,
    inside: bool,
    marked: bool,
    on: bool,
}

impl<'a, M: 'a> Ring<'a, M> {
    /// Of what is in a window's bar: closer to it.
    #[must_use]
    pub fn in_bar(mut self) -> Self {
        self.gap = tokens::now().window.focus_gap;
        self
    }

    /// Drawn just inside the edge, where what holds it would cut it: a row of
    /// a list from side to side. It goes there by itself where the end of
    /// what is seen is nearer than the ring.
    #[must_use]
    pub fn inside(mut self) -> Self {
        self.inside = true;
        self
    }

    /// The ink of what is written there, for a ring inside: on a plate of the
    /// accent, its own would not be seen.
    #[must_use]
    pub fn written_in(mut self, ink: Color) -> Self {
        self.inner = ink;
        self
    }

    /// The keyboard is on it, where the program moves it itself.
    #[must_use]
    pub fn marked(mut self, marked: bool) -> Self {
        self.marked = marked;
        self
    }
}

/// Where the ring is: its outer edge and its corners.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawn {
    bounds: Rectangle,
    radius: Radius,
    inside: bool,
}

/// Round `of`, `out` from it to the ring's outer edge; inside, where that
/// would leave `seen`.
fn drawn(of: Rectangle, radius: Radius, out: f32, inside: bool, seen: &Rectangle) -> Drawn {
    let round = of.expand(out);
    let fits = round.x >= seen.x
        && round.y >= seen.y
        && round.x + round.width <= seen.x + seen.width
        && round.y + round.height <= seen.y + seen.height;
    if inside || !fits {
        return Drawn { bounds: of, radius, inside: true };
    }
    let [a, b, c, d]: [f32; 4] = radius.into();
    Drawn { bounds: round, radius: [a + out, b + out, c + out, d + out].into(), inside: false }
}

/// Takes the keyboard from what has it, for a menu that opens: its rows are
/// next, by an arrow or Tab, and the button that opened it has no ring beside
/// theirs. In `hoje`, whose menus take no arrows, it does nothing.
pub fn let_go<T: Send + 'static>() -> cosmic::iced::Task<T> {
    if tokens::now().nevoa() { cosmic::iced::runtime::task::widget(unfocus()) } else { cosmic::iced::Task::none() }
}

/// What had the keyboard when a menu opened, for Escape to give it back. With
/// the pointer nothing had it, and nothing gets it.
///
/// By its place in the window: what is before it is to be the same when the
/// menu goes, and the menu is after it.
#[derive(Debug, Clone, Default)]
pub struct Kept(Arc<Mutex<Option<usize>>>);

impl Kept {
    /// As [`let_go`], and knows what had it.
    pub fn let_go<T: Send + 'static>(&self) -> cosmic::iced::Task<T> {
        self.set(None);
        if tokens::now().nevoa() { cosmic::iced::runtime::task::widget(self.taking()) } else { cosmic::iced::Task::none() }
    }

    /// Gives it back, once.
    pub fn back<T: Send + 'static>(&self) -> cosmic::iced::Task<T> {
        self.giving().map_or_else(cosmic::iced::Task::none, cosmic::iced::runtime::task::widget)
    }

    fn set(&self, at: Option<usize>) -> Option<usize> {
        std::mem::replace(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner), at)
    }

    pub(crate) fn taking(&self) -> Take {
        Take { kept: self.clone(), next: 0 }
    }

    pub(crate) fn giving(&self) -> Option<Give> {
        self.set(None).map(|at| Give { at, next: 0 })
    }
}

/// See [`Kept::let_go`].
pub(crate) struct Take {
    kept: Kept,
    next: usize,
}

impl<T> Operation<T> for Take {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        operate(self);
    }

    fn focusable(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
        if state.is_focused() {
            self.kept.set(Some(self.next));
            state.unfocus();
        }
        self.next += 1;
    }
}

/// See [`Kept::back`].
pub(crate) struct Give {
    at: usize,
    next: usize,
}

impl<T> Operation<T> for Give {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        operate(self);
    }

    fn focusable(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
        if self.next == self.at { state.focus() } else { state.unfocus() }
        self.next += 1;
    }
}

/// Whether something has the keyboard.
struct Asked(bool);

impl Operation for Asked {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn focusable(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
        self.0 |= state.is_focused();
    }
}

/// Whether something of `content` has it.
pub(crate) fn has_keyboard<M>(content: &mut Element<'_, M>, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer) -> bool {
    let mut asked = Asked(false);
    content.as_widget_mut().operate(tree, layout, renderer, &mut asked);
    asked.0
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Focused(bool);

impl<M> Ring<'_, M> {
    fn ask(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer) -> bool {
        let focused = has_keyboard(&mut self.content, &mut tree.children[0], layout, renderer);
        let state = tree.state.downcast_mut::<Focused>();
        std::mem::replace(&mut state.0, focused) != focused
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Ring<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Focused>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Focused::default())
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
        if self.on {
            self.ask(tree, layout, renderer);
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
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        // The pointer going about changes nothing of it.
        let moved = matches!(event, Event::Mouse(mouse::Event::CursorMoved { .. }));
        if self.on && !moved && self.ask(tree, layout, renderer) {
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
        if !self.on || !(self.marked || tree.state.downcast_ref::<Focused>().0) {
            return;
        }
        let ring = drawn(layout.bounds(), self.radius, self.gap + self.width, self.inside, viewport);
        let ink = if ring.inside { self.inner } else { self.ink };
        // Over what is in it, which has a layer of its own.
        renderer.with_layer(*viewport, |renderer| {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: ring.bounds,
                    border: Border { width: self.width, color: ink, radius: ring.radius },
                    shadow: Shadow::default(),
                    snap: true,
                },
                Color::TRANSPARENT,
            );
        });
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

impl<'a, M: 'a> From<Ring<'a, M>> for Element<'a, M> {
    fn from(r: Ring<'a, M>) -> Self {
        Element::new(r)
    }
}

/// `button`, one that a program draws itself and shows no word of what it
/// does: called `name`, for who hears the screen and in the tip under the
/// pointer, and with the ring. `radius` is the corner of what is seen.
pub fn named<'a, M: Clone + 'static>(
    button: widget::button::Button<'a, M>,
    name: impl Into<Cow<'a, str>>,
    radius: impl Into<Radius>,
    p: &Palette,
) -> Named<'a, M> {
    let name = name.into();
    Named { ring: ring(called(button, name.clone()), radius, p), name, tip: true, palette: *p }
}

/// See [`named`].
#[allow(missing_debug_implementations)]
pub struct Named<'a, M> {
    ring: Ring<'a, M>,
    name: Cow<'a, str>,
    tip: bool,
    palette: Palette,
}

impl<'a, M: Clone + 'static> Named<'a, M> {
    /// No tip: its name is written by it, or there is no room for one.
    #[must_use]
    pub fn no_tip(mut self) -> Self {
        self.tip = false;
        self
    }

    /// As [`Ring::in_bar`].
    #[must_use]
    pub fn in_bar(mut self) -> Self {
        self.ring = self.ring.in_bar();
        self
    }

    /// As [`Ring::inside`].
    #[must_use]
    pub fn inside(mut self) -> Self {
        self.ring = self.ring.inside();
        self
    }

    /// As [`Ring::written_in`].
    #[must_use]
    pub fn written_in(mut self, ink: Color) -> Self {
        self.ring = self.ring.written_in(ink);
        self
    }

    pub fn view(self) -> Element<'a, M> {
        if self.tip { tip(self.ring, self.name, self.palette) } else { self.ring.into() }
    }
}

impl<'a, M: Clone + 'static> From<Named<'a, M>> for Element<'a, M> {
    fn from(n: Named<'a, M>) -> Self {
        n.view()
    }
}

/// `button` with its name for who hears the screen.
pub(crate) fn called<'a, M: Clone + 'static>(button: widget::button::Button<'a, M>, name: Cow<'a, str>) -> widget::button::Button<'a, M> {
    #[cfg(feature = "a11y")]
    let button = button.name(name);
    #[cfg(not(feature = "a11y"))]
    drop(name);
    button
}

/// `content` with `name` by it once the pointer or the keyboard has been on
/// it for a while. In `hoje` there is none.
pub fn tip<'a, M: Clone + 'static>(content: impl Into<Element<'a, M>>, name: impl Into<Cow<'a, str>>, p: Palette) -> Element<'a, M> {
    tip_of(content, name.into(), None, false, p)
}

/// [`tip`], no wider than the [`band`] it is in and inside it: a name with no
/// room there on one line goes on two, then ends in `…`.
pub fn tip_within<'a, M: Clone + 'static>(content: impl Into<Element<'a, M>>, name: impl Into<Cow<'a, str>>, p: Palette) -> Element<'a, M> {
    tip_of(content, name.into(), None, true, p)
}

/// `content`, a card, as what the [`tip_within`]s in it keep to, from its left
/// edge to its right one. Nothing else of it is other.
pub fn band<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(Banded(content.into()))
}

/// [`tip`], with `more` to be known of it under its name.
pub fn tip_more<'a, M: Clone + 'static>(content: impl Into<Element<'a, M>>, name: impl Into<Cow<'a, str>>, more: &'static str, p: Palette) -> Element<'a, M> {
    tip_of(content, name.into(), Some(more), false, p)
}

/// The most lines of a tip in a [`band`].
const TIP_LINES: usize = 2;

fn tip_of<'a, M: Clone + 'static>(
    content: impl Into<Element<'a, M>>,
    name: Cow<'a, str>,
    more: Option<&'static str>,
    within: bool,
    mut p: Palette,
) -> Element<'a, M> {
    if !p.nevoa {
        return content.into();
    }
    let t = &tokens::now().tip;
    // Inside a program's own surface there is no glass to have behind it.
    (p.place, p.glass) = (Place::Solid, None);
    let line = |words: Cow<'a, str>, ink: Color| text::styled(words, Style::Readout, false).size(Pixels(text::px(t.text))).class(cosmic::style::Text::Color(ink));
    let tall = within.then(|| {
        let name = name.clone();
        let tall = sheet::sheet(p, |p| {
            let lines = line(name, p.fg).wrapping(Wrapping::WordOrGlyph).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(TIP_LINES)));
            // As far from the edges as the one line is.
            container(lines).padding([((t.height - Style::Readout.line_height()) / 2.0).max(0.0), t.pad_x])
        });
        tall.corners(t.radius).into()
    });
    let sheet = sheet::sheet(p, |p| {
        let name = container(line(name, p.fg)).center_y(t.height);
        let words: Element<'a, M> = match more {
            // As far from the edge as the one line is.
            Some(more) => widget::column::with_children(vec![name.into(), line(more.into(), p.fg_subtle).into()]).padding([0.0, 0.0, t.gap, 0.0]).into(),
            None => name.into(),
        };
        container(words).padding([0.0, t.pad_x])
    });
    Element::new(Tip { content: content.into(), tip: sheet.corners(t.radius).into(), tall, gap: t.gap, delay: Duration::from_millis(u64::from(t.delay_ms)) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{contrast, over};

    const SEEN: Rectangle = Rectangle { x: 0.0, y: 0.0, width: 200.0, height: 100.0 };

    #[test]
    fn the_ring_is_the_drawing_s() {
        let of = Rectangle { x: 20.0, y: 20.0, width: 30.0, height: 30.0 };
        let ring = drawn(of, 12.0.into(), 4.5, false, &SEEN);
        assert_eq!(ring.bounds, Rectangle { x: 15.5, y: 15.5, width: 39.0, height: 39.0 });
        // 2.5 thick, so that its inner corner is the control's and 2 more.
        assert_eq!(<[f32; 4]>::from(ring.radius), [16.5; 4]);
        let set = tokens::now();
        assert_eq!((set.control.focus_w, set.control.focus_gap, set.window.focus_gap), (2.5, 2.0, 1.0));
    }

    #[test]
    fn one_that_would_be_cut_goes_inside() {
        for (x, y) in [(2.0, 20.0), (20.0, 3.0), (168.0, 20.0), (20.0, 68.0)] {
            let of = Rectangle { x, y, width: 30.0, height: 30.0 };
            assert_eq!(drawn(of, 9.0.into(), 4.5, false, &SEEN), Drawn { bounds: of, radius: 9.0.into(), inside: true }, "{x}, {y}");
        }
        let of = Rectangle { x: 20.0, y: 20.0, width: 30.0, height: 30.0 };
        assert!(drawn(of, 9.0.into(), 4.5, true, &SEEN).inside && !drawn(of, 9.0.into(), 4.5, false, &SEEN).inside);
    }

    /// On a page, on a card and on a bar of glass, in the user's accent too.
    #[test]
    fn it_is_seen_in_any_accent() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for dark in [true, false] {
            let lume_tokens::Paint::Color { opaque, .. } = set.palette.accent.get(dark) else { panic!() };
            let own = tokens::color(opaque);
            let picked = [0x006ECE, 0xFFD60A, 0x222222, 0xF0F0F0].map(|h: u32| Color::from_rgb8((h >> 16) as u8, (h >> 8) as u8, h as u8));
            for accent in [own].into_iter().chain(picked) {
                let p = Palette::of(&set, dark, accent, 1.0, true);
                let ink = p.focus_ink();
                if accent == own {
                    assert_eq!(ink, own);
                }
                let card = over(p.sheet.solid, p.sheet.card_solid, p.sheet.card_solid.a);
                for ground in [p.sheet.solid, card] {
                    assert!(contrast(ink, ground) >= 3.0, "{accent:?} dark {dark}: {:.2}", contrast(ink, ground));
                }
            }
            let blue = Color::from_rgb8(0x00, 0x6E, 0xCE);
            assert_eq!(Palette::of(&set, dark, blue, 1.0, true).focus_ink() == blue, !dark, "only where it was not seen");
        }
    }
}
