// SPDX-License-Identifier: GPL-3.0-or-later
//! The island's pill with nothing to show: a dormant handle that wakes into
//! "Open Hub" under the pointer.
//!
//! It grows on the bar's own frames and is only drawn anew: its layout is that
//! of the woken pill all along. As messages, each frame of it built the view of
//! every window of the bar.

use std::time::Instant;

use cosmic::Element;
use cosmic::iced::core::renderer::{self, Renderer as _};
use cosmic::iced::core::widget::{Id, Operation, Tree, tree};
use cosmic::iced::core::{Clipboard, Layout, Shell, Size, Vector, Widget, layout};
use cosmic::iced::{Background, Border, Color, Event, Length, Rectangle, Shadow, mouse, window};
use lume_ui::pace::FrameClock;

use crate::surfaces::island::{Spring, glass::Handle};

/// Damped springs: awake, and back to sleep.
const WAKE: (f32, f32) = (280.0, 27.0);
const SLEEP: (f32, f32) = (240.0, 26.5);

/// The handle's height, asleep and awake.
const HEIGHT: (f32, f32) = (8.0, 24.0);

pub(crate) struct IdlePill<'a, M> {
    pub id: Id,
    pub label: Element<'a, M>,
    /// The pointer is on it.
    pub awake: bool,
    pub animated: bool,
    /// Hanging from the screen's edge, not floating in the bar.
    pub notch: bool,
    /// A popup was just absorbed into it: 0 to 1.
    pub swell: f32,
    /// What it is painted with.
    pub handle: Handle,
}

struct Waking {
    level: Spring,
    clock: FrameClock,
}

impl Waking {
    /// Moves on to the frame at `now`; `true` while it wants another.
    fn advance(&mut self, now: Instant, awake: bool, animated: bool) -> bool {
        self.level.head(if awake { 1.0 } else { 0.0 });
        if !animated {
            self.level.land();
        }
        if !self.level.moving() {
            self.clock.stop();
            return false;
        }
        self.level.step(self.clock.step(now), if awake { WAKE } else { SLEEP });
        true
    }
}

/// How wide it is, asleep and awake; it is laid out awake.
pub(crate) const fn widths(notch: bool) -> (f32, f32) {
    if notch { (54.0, 94.0) } else { (48.0, 88.0) }
}

impl<M> IdlePill<'_, M> {
    fn width(&self) -> (f32, f32) {
        widths(self.notch)
    }

    /// The pill as it is drawn now, in the middle of its layout.
    fn bounds(&self, layout: Rectangle, level: f32) -> Rectangle {
        let (asleep, awake) = self.width();
        let width = (asleep + (awake - asleep) * level + 16.0 * self.swell).max(44.0);
        let height = (HEIGHT.0 + (HEIGHT.1 - HEIGHT.0) * level + 2.2 * self.swell).clamp(8.0, 34.0);
        Rectangle {
            x: layout.center_x() - width / 2.0,
            y: if self.notch { layout.y } else { layout.center_y() - height / 2.0 },
            width,
            height,
        }
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for IdlePill<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Waking>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Waking { level: Spring::at(0.0, (0.003, 0.02)), clock: FrameClock::default() })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.label)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.label));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.width().1), Length::Fixed(HEIGHT.1))
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, _: &layout::Limits) -> layout::Node {
        let size = Size::new(self.width().1, HEIGHT.1);
        let limits = layout::Limits::new(Size::ZERO, size);
        let label = self.label.as_widget_mut().layout(&mut tree.children[0], renderer, &limits);
        let at = label.size();
        let label = label.move_to(((size.width - at.width) / 2.0, (size.height - at.height) / 2.0));
        layout::Node::with_children(size, vec![label])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, _: &cosmic::Renderer, operation: &mut dyn Operation) {
        // Where the island grows out of: what is drawn, not what is laid out.
        let level = tree.state.downcast_ref::<Waking>().level.val.clamp(0.0, 1.0);
        operation.container(Some(&self.id), self.bounds(layout.bounds(), level));
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        _: Layout<'_>,
        _: mouse::Cursor,
        _: &cosmic::Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _: &Rectangle,
    ) {
        if let Event::Window(window::Event::RedrawRequested(now)) = event
            && tree.state.downcast_mut::<Waking>().advance(*now, self.awake, self.animated)
        {
            shell.request_redraw();
        }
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
        let waking = tree.state.downcast_ref::<Waking>();
        let level = waking.level.val.clamp(0.0, 1.0);
        let bounds = self.bounds(layout.bounds(), level);
        // Opaque, border and all: the island takes this one's place with the
        // very same pixels (`surfaces/island.rs`).
        let boost = (0.12 * self.swell).max(0.0);
        let border = if self.notch {
            let low = 7.0 + 5.0 * level;
            let radius =
                cosmic::iced::border::Radius { top_left: 0.0, top_right: 0.0, bottom_right: low, bottom_left: low };
            Border { radius, width: 0.0, color: Color::TRANSPARENT }
        } else {
            let lit = |v: f32| (v + boost).min(v + 0.23).min(1.0);
            let edge = self.handle.edge;
            let edge = Color::from_rgb(lit(edge.r), lit(edge.g), lit(edge.b));
            Border { radius: (bounds.height / 2.0).into(), width: 0.75, color: edge }
        };
        let shadow = Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.18 * level),
            offset: Vector::new(0.0, level),
            blur_radius: 5.0 * level,
        };
        let rest = renderer::Quad::default();
        renderer.fill_quad(
            renderer::Quad { bounds, border, shadow, snap: rest.snap && !waking.level.moving() },
            Background::Color(self.handle.fill),
        );
        let shown = ((level - 0.35) / 0.65).clamp(0.0, 1.0);
        if shown > 0.0 && let Some(label) = layout.children().next() {
            let by = Vector::new(0.0, bounds.center_y() - layout.bounds().center_y());
            renderer::Renderer::with_translation(renderer, by, |renderer| {
                renderer::Renderer::with_opacity(renderer, shown, |renderer| {
                    self.label.as_widget().draw(&tree.children[0], renderer, theme, style, label, cursor, viewport);
                });
            });
        }
    }
}

impl<'a, M: 'a> From<IdlePill<'a, M>> for Element<'a, M> {
    fn from(pill: IdlePill<'a, M>) -> Self {
        Element::new(pill)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn it_wakes_and_goes_back_to_sleep_and_then_wants_no_frame() {
        let mut waking = Waking { level: Spring::at(0.0, (0.003, 0.02)), clock: FrameClock::default() };
        let mut now = Instant::now();
        for (awake, to) in [(true, 1.0), (false, 0.0)] {
            let mut frames = 0;
            while waking.advance(now, awake, true) {
                now += Duration::from_micros(16_667);
                frames += 1;
                assert!(frames < 120);
            }
            assert!(frames > 8, "{frames}");
            assert_eq!(waking.level.val, to);
            now += Duration::from_secs(2);
        }
        assert!(!waking.advance(now, true, false), "with the animations off it is just awake");
        assert_eq!(waking.level.val, 1.0);
    }
}
