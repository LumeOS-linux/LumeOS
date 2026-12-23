// SPDX-License-Identifier: GPL-3.0-or-later
//! The hover veil: a rounded tint behind an item, faded by the widget itself.
//!
//! A hover that is only a look used to be a message: every one of them runs
//! the app's `update` and rebuilds and redraws the view of EVERY window of
//! the process (bar, dock, popovers, toasts), and still the tint changed in a
//! single frame. Here the transition lives in the widget's own state and asks
//! for frames with `request_redraw`, which redraws this window alone and
//! stops by itself when the fade ends.
//!
//! Only the quad's opacity moves. The content is never tinted: a glyph drawn
//! in a new colour is a new rasterisation of its SVG.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cosmic::iced::core::event::Event;
use cosmic::iced::core::widget::{Operation, Tree, tree};
use cosmic::iced::core::{Clipboard, Layout, Rectangle, Shell, Size, Widget, layout, mouse, overlay, renderer};
use cosmic::iced::{Background, Border, Color, Length, Vector, touch, window};
use cosmic::Element;
use lume_ui::anim::ease;
use lume_ui::relief::{self, Relief};

/// In: quick enough to sit under the pointer. Out: slower, so a pointer
/// crossing a row leaves a trail instead of a blink.
const IN: Duration = Duration::from_millis(90);
const OUT: Duration = Duration::from_millis(180);

/// settings.json `shell_animations`, told by the bar whenever it reads it
/// (the rows are built far from anything that knows the setting).
static ANIMATED: AtomicBool = AtomicBool::new(true);

/// Off: every veil goes on and off at once.
pub fn set_animated(on: bool) {
    ANIMATED.store(on, Ordering::Relaxed);
}

/// `content` over a veil of `color` (its resting opacity when hovered) with
/// corners of `radius`, drawn at the content's bounds.
pub fn veil<'a, M: 'a>(content: impl Into<Element<'a, M>>, color: Color, radius: f32) -> Veil<'a, M> {
    Veil { content: content.into(), color, pressed: None, relief: None, radius, enabled: true }
}

pub struct Veil<'a, M> {
    content: Element<'a, M>,
    color: Color,
    pressed: Option<Color>,
    relief: Option<Relief>,
    radius: f32,
    enabled: bool,
}

impl<M> Veil<'_, M> {
    /// The tint while the left button holds the item, at once and without a
    /// fade: a press is answered in the same frame.
    pub fn pressed(mut self, color: Color) -> Self {
        self.pressed = Some(color);
        self
    }

    /// Under the pointer it is this plate, with its shadows, not the flat tint;
    /// held, the pressed tint alone.
    pub fn relief(mut self, relief: Relief) -> Self {
        self.relief = Some(relief);
        self
    }

    /// Off: not hovered wherever the pointer is (a segment being dragged, a
    /// disabled row).
    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    /// Off too while `off` (an item lit some other way).
    pub fn unless(mut self, off: bool) -> Self {
        self.enabled &= !off;
        self
    }
}

impl<'a, M: 'a> From<Veil<'a, M>> for Element<'a, M> {
    fn from(v: Veil<'a, M>) -> Self {
        Element::new(v)
    }
}

/// How lit the veil is (0 to 1), and where it is going.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fade {
    on: bool,
    from: f32,
    start: Instant,
}

impl Fade {
    fn at_rest(on: bool, now: Instant) -> Self {
        Fade { on, from: if on { 1.0 } else { 0.0 }, start: now }
    }

    fn target(&self) -> f32 {
        if self.on { 1.0 } else { 0.0 }
    }

    /// Turned from wherever it is: crossing back mid-fade never jumps.
    fn turn(&mut self, on: bool, now: Instant, animated: bool) {
        if self.on == on {
            return;
        }
        let from = self.value(now);
        *self = if animated { Fade { on, from, start: now } } else { Fade::at_rest(on, now) };
    }

    fn value(&self, now: Instant) -> f32 {
        let target = self.target();
        if self.from == target {
            return target;
        }
        let all = if self.on { IN } else { OUT };
        let t = now.saturating_duration_since(self.start).as_secs_f32() / all.as_secs_f32();
        if t >= 1.0 { target } else { self.from + (target - self.from) * ease::out_cubic(t) }
    }

    fn running(&self, now: Instant) -> bool {
        self.value(now) != self.target()
    }
}

#[derive(Debug, Default)]
struct State {
    /// None until the first event: an item made under the pointer starts lit
    /// (a rebuilt tree must not blink its hover).
    fade: Option<Fade>,
    /// The last frame's time, what `draw` shows.
    now: Option<Instant>,
    pressed: bool,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Veil<'_, M> {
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
        self.content
            .as_widget_mut()
            .update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);

        let frame = match event {
            Event::Window(window::Event::RedrawRequested(now)) => Some(*now),
            Event::Mouse(_) | Event::Touch(touch::Event::FingerPressed { .. } | touch::Event::FingerLifted { .. }) => None,
            _ => return,
        };
        let state = tree.state.downcast_mut::<State>();
        let now = frame.unwrap_or_else(Instant::now);
        let over = self.enabled && cursor.is_over(layout.bounds());

        let fade = state.fade.get_or_insert_with(|| Fade::at_rest(over, now));
        if fade.on != over {
            fade.turn(over, now, ANIMATED.load(Ordering::Relaxed));
            shell.request_redraw();
        }
        if self.pressed.is_some() {
            let held = match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => over,
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left) | mouse::Event::CursorLeft) => false,
                _ => state.pressed && self.enabled,
            };
            if held != state.pressed {
                state.pressed = held;
                shell.request_redraw();
            }
        }
        if let Some(now) = frame {
            state.now = Some(now);
            if fade.running(now) {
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
        use cosmic::iced::core::Renderer as _;
        let state = tree.state.downcast_ref::<State>();
        let lit = match (state.fade, state.now) {
            (Some(fade), Some(now)) => fade.value(now),
            _ => 0.0,
        };
        let held = self.pressed.filter(|_| state.pressed && state.fade.is_some_and(|f| f.on));
        let tint = held.unwrap_or(Color { a: self.color.a * lit, ..self.color });
        if let (Some(plate), None) = (self.relief, held) {
            if lit > 0.0 {
                let of = |c: Color| Color { a: c.a * lit, ..c };
                let shadows = plate.shadows.map(|s| cosmic::iced::Shadow { color: of(s.color), ..s });
                let plate = Relief { fill: plate.fill.map(of), shadows, ..plate };
                relief::draw(renderer, layout.bounds(), self.radius, &plate, style.scale_factor as f32);
            }
        } else if tint.a > 0.0 {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: layout.bounds(),
                    border: Border { radius: self.radius.into(), ..Default::default() },
                    ..Default::default()
                },
                Background::Color(tint),
            );
        }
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

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut cosmic::iced::core::clipboard::DndDestinationRectangles,
    ) {
        self.content.as_widget().drag_destinations(&tree.children[0], layout, renderer, dnd_rectangles);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn fades_in_and_out_and_rests() {
        let t0 = Instant::now();
        let mut f = Fade::at_rest(false, t0);
        assert_eq!(f.value(t0), 0.0);
        assert!(!f.running(t0));
        f.turn(true, t0, true);
        assert!(f.running(t0));
        let mid = f.value(t0 + ms(30));
        assert!(mid > 0.0 && mid < 1.0);
        assert_eq!(f.value(t0 + IN), 1.0);
        assert!(!f.running(t0 + IN));
        f.turn(false, t0 + ms(500), true);
        assert!(f.running(t0 + ms(500) + IN));
        assert_eq!(f.value(t0 + ms(500) + OUT), 0.0);
        assert!(!f.running(t0 + ms(500) + OUT));
    }

    #[test]
    fn turns_from_where_it_is() {
        let t0 = Instant::now();
        let mut f = Fade::at_rest(false, t0);
        f.turn(true, t0, true);
        let t1 = t0 + ms(40);
        let before = f.value(t1);
        f.turn(false, t1, true);
        assert!((f.value(t1) - before).abs() < 1e-4);
        assert!(f.value(t1 + ms(20)) < before);
        // The same way again is no new start.
        let same = f;
        f.turn(false, t1 + ms(10), true);
        assert_eq!(f, same);
    }

    #[test]
    fn at_once_without_animations() {
        let t0 = Instant::now();
        let mut f = Fade::at_rest(false, t0);
        f.turn(true, t0, false);
        assert_eq!(f.value(t0), 1.0);
        assert!(!f.running(t0));
        f.turn(false, t0, false);
        assert_eq!(f.value(t0), 0.0);
        assert!(!f.running(t0));
    }
}
