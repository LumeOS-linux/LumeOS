//! The focused desktop changing, as Workspaces.qml shows it: the pills'
//! colours melt (Behavior on color, animBase OutCubic) and an accent ring
//! slides from the old pill to the new one and fades out (focusHalo: x
//! animSlow OutBack, width animSlow OutCubic, opacity 0.7 → 0 in animFlash).

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay};
use cosmic::iced::{Background, Border, Color, Event, Length, Rectangle, Size, Vector};
use lume_ui::anim::{self, ease};

use crate::PILL_H;

/// The ring's gap around the pill (QML: 4 px outside it).
const RING_GAP: f32 = 4.0;
/// Theme.emphasisBorderWidth.
const RING_WIDTH: f32 = 1.0;
/// haloPulse's start.
const RING_ALPHA: f32 = 0.7;

/// The last change of the focused desktop.
#[derive(Debug, Clone, Copy, Default)]
pub struct Switch {
    /// The focused desktop as last seen.
    pub active: i32,
    /// The one before it.
    pub from: i32,
    /// When it changed; None once it settled (or with animations off).
    pub start: Option<Instant>,
}

impl Switch {
    /// Takes in the focused desktop: a change starts the melt and the ring.
    pub fn see(&mut self, active: i32, animations: bool, now: Instant) {
        if active == self.active {
            if self.start.is_some_and(|s| now.saturating_duration_since(s) >= total()) {
                self.start = None;
            }
            return;
        }
        // The first look (nothing before) and no animations: as it is.
        let animate = animations && self.active != 0;
        self.from = self.active;
        self.active = active;
        self.start = animate.then_some(now);
    }

    pub fn running(&self, now: Instant) -> bool {
        self.start.is_some_and(|s| now.saturating_duration_since(s) < total())
    }

    fn elapsed(&self, now: Instant, ms: u64) -> Option<f32> {
        self.start.map(|s| now.saturating_duration_since(s).as_secs_f32() * 1000.0 / ms.max(1) as f32)
    }

    /// How much the desktop `id` looks focused now, 0 to 1: the colours
    /// between the two, melting.
    pub fn activeness(&self, id: i32, now: Instant) -> f32 {
        let settled = if id == self.active { 1.0 } else { 0.0 };
        let Some(t) = self.elapsed(now, anim::BASE) else { return settled };
        let t = ease::out_cubic(t);
        if id == self.active && id != self.from {
            t
        } else if id == self.from && id != self.active {
            1.0 - t
        } else {
            settled
        }
    }

    /// The ring now: how far along from the old pill (x and width) and how
    /// visible; None when there is none.
    pub fn ring(&self, now: Instant) -> Option<Ring> {
        let fade = self.elapsed(now, anim::FLASH)?;
        if fade >= 1.0 {
            return None;
        }
        let slide = self.elapsed(now, anim::SLOW).unwrap_or(1.0);
        Some(Ring {
            x: ease::out_back(slide, anim::OVERSHOOT_POP),
            width: ease::out_cubic(slide),
            alpha: RING_ALPHA * (1.0 - ease::out_cubic(fade)),
        })
    }
}

fn total() -> Duration {
    anim::ms(anim::BASE.max(anim::SLOW).max(anim::FLASH))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ring {
    pub x: f32,
    pub width: f32,
    pub alpha: f32,
}

/// Draws the ring over a row of pills: from its child `from` to its child
/// `to` (indices in the row; the old one gone, it shows on the new one).
pub fn over_row<'a, M: 'a>(
    row: impl Into<Element<'a, M>>,
    ring: Option<Ring>,
    from: Option<usize>,
    to: Option<usize>,
    color: Color,
) -> Element<'a, M> {
    Element::new(Halo { content: row.into(), ring, from, to, color })
}

struct Halo<'a, M> {
    content: Element<'a, M>,
    ring: Option<Ring>,
    from: Option<usize>,
    to: Option<usize>,
    color: Color,
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

impl<M> Halo<'_, M> {
    fn ring_bounds(&self, layout: Layout<'_>) -> Option<(Rectangle, f32)> {
        let ring = self.ring?;
        let to = layout.children().nth(self.to?)?.bounds();
        let from = self.from.and_then(|i| layout.children().nth(i)).map_or(to, |l| l.bounds());
        let x = lerp(from.x, to.x, ring.x);
        let width = lerp(from.width, to.width, ring.width);
        // The pill sits centred in its full-height hit area.
        let y = to.center_y() - PILL_H / 2.0;
        let bounds = Rectangle {
            x: x - RING_GAP,
            y: y - RING_GAP,
            width: width + 2.0 * RING_GAP,
            height: PILL_H + 2.0 * RING_GAP,
        };
        Some((bounds, ring.alpha))
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Halo<'_, M> {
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
        if let Some((bounds, alpha)) = self.ring_bounds(layout)
            && alpha > 0.01
        {
            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    border: Border {
                        radius: (bounds.height / 2.0).into(),
                        width: RING_WIDTH,
                        color: Color { a: self.color.a * alpha, ..self.color },
                    },
                    ..renderer::Quad::default()
                },
                Background::Color(Color::TRANSPARENT),
            );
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
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_colours_melt_and_the_ring_slides_then_goes() {
        let t0 = Instant::now();
        let mut s = Switch::default();
        s.see(1, true, t0);
        // The first look is as it is.
        assert!(s.start.is_none() && s.activeness(1, t0) == 1.0 && s.ring(t0).is_none());
        s.see(2, true, t0);
        assert_eq!((s.from, s.active), (1, 2));
        assert!(s.activeness(2, t0) < 0.01 && s.activeness(1, t0) > 0.99);
        let mid = t0 + anim::ms(anim::BASE / 2);
        let (a2, a1) = (s.activeness(2, mid), s.activeness(1, mid));
        assert!(a2 > 0.5 && a2 < 1.0 && (a1 + a2 - 1.0).abs() < 1e-4, "{a2} {a1}");
        assert_eq!(s.activeness(3, mid), 0.0);
        let r = s.ring(mid).unwrap();
        assert!(r.x > 0.0 && r.x < 1.0 && r.alpha > 0.0 && r.alpha < RING_ALPHA);
        let end = t0 + total();
        assert!(s.ring(end).is_none() && s.activeness(2, end) == 1.0 && !s.running(end));
        s.see(2, true, end);
        assert!(s.start.is_none());
        // No animations: at once.
        s.see(3, false, end);
        assert!(s.activeness(3, end) == 1.0 && s.ring(end).is_none());
    }
}
