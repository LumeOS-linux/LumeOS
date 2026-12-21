// SPDX-License-Identifier: GPL-3.0-or-later
//! The bar's island pill coming and going: when something starts to show in
//! it (media, mostly) it grows out of the dormant handle, and when it is gone
//! it goes back into it, on the island's own spring ([`Feel::pill`],
//! `[island.pill]` of tuning.toml). Before, the one took the other's place at
//! once.
//!
//! Like the island, it is laid out once, as it is at rest, and only drawn
//! anew on the bar's frames: a frame lays out nothing.

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::core::renderer::{self, Renderer as _};
use cosmic::iced::core::widget::{Id, Operation, Tree, tree};
use cosmic::iced::core::{Clipboard, Layout, Shell, Size, Vector, Widget, layout};
use cosmic::iced::{Background, Border, Color, Event, Length, Rectangle, Shadow, mouse, window};

use super::morph::{Feel, Morph, Pill, Told};
use crate::topbar::IslandPhysics;

/// How the pill is painted at rest.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PillCoat {
    pub bg: Color,
    pub border: Border,
    pub shadow: Shadow,
}

pub(crate) struct PillGrow<'a, M> {
    pub id: Id,
    /// What the pill shows, padded, without a background of its own.
    pub content: Element<'a, M>,
    pub coat: PillCoat,
    /// Hanging from the screen's edge, not floating in the bar.
    pub notch: bool,
    /// When it started to show: new since then, it grows out of the handle.
    pub grow_at: Option<Instant>,
    /// What it shows is gone: it goes back into the handle, and says so.
    pub leaving: bool,
    pub animated: bool,
    pub physics: IslandPhysics,
    pub on_gone: M,
}

#[derive(Default)]
struct Growing {
    morph: Option<Morph>,
    /// No frame of it yet.
    fresh: bool,
    told_gone: bool,
}

/// A pill new this long after it started to show grows; later, it is a new
/// window of the bar (another display, the island gone) and is there at once.
const GROWS_FOR: Duration = Duration::from_millis(400);

/// The dormant handle (`idle_pill.rs`, asleep).
fn handle(notch: bool) -> Pill {
    if notch { Pill { w: 54.0, h: 8.0, r: 7.0, y: 0.0, dx: 0.0 } } else { Pill { w: 48.0, h: 8.0, r: 4.0, y: 0.0, dx: 0.0 } }
}

impl<M> PillGrow<'_, M> {
    /// The pill at rest, laid out `size`.
    fn rest(&self, size: Size) -> Pill {
        let r = if self.notch { self.coat.border.radius.bottom_right } else { size.height / 2.0 };
        Pill { w: size.width, h: size.height, r, y: 0.0, dx: 0.0 }
    }

    /// The capsule drawn now: bounds, radius, and how far it is grown (0 the
    /// handle, 1 the pill).
    fn drawn(&self, state: &Growing, at: Rectangle) -> (Rectangle, f32, f32, f32) {
        let (w, h, r, dx, p, shown) = match state.morph {
            Some(morph) => {
                let shape = morph.shape(at.height);
                (shape.w, shape.h, shape.r, shape.dx, shape.p, morph.fades().1)
            }
            None if state.fresh && self.grow_at.is_some() && self.animated => {
                let handle = handle(self.notch);
                (handle.w, handle.h, handle.r, 0.0, 0.0, 0.0)
            }
            None => (at.width, at.height, self.rest(at.size()).r, 0.0, 1.0, 1.0),
        };
        let y = if self.notch { at.y } else { at.center_y() - h / 2.0 };
        let r = if self.notch { r } else { h / 2.0 };
        (Rectangle { x: at.center_x() + dx - w / 2.0, y, width: w, height: h }, r, p, shown)
    }
}

impl<M: Clone> Widget<M, cosmic::Theme, cosmic::Renderer> for PillGrow<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Growing>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Growing { fresh: true, ..Growing::default() })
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

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let content = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(content.size(), vec![content])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, _: &cosmic::Renderer, operation: &mut dyn Operation) {
        // Where the island grows out of: what is drawn, not what is laid out.
        let (bounds, ..) = self.drawn(tree.state.downcast_ref::<Growing>(), layout.bounds());
        operation.container(Some(&self.id), bounds);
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
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            let at = layout.bounds();
            let rest = self.rest(at.size());
            let state = tree.state.downcast_mut::<Growing>();
            if self.step(state, *now, rest, at.height, shell) {
                shell.request_redraw();
            }
        }
        if let Some(content) = layout.children().next() {
            self.content
                .as_widget_mut()
                .update(&mut tree.children[0], event, content, cursor, renderer, clipboard, shell, viewport);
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
        layout.children().next().map_or_else(mouse::Interaction::default, |content| {
            self.content.as_widget().mouse_interaction(&tree.children[0], content, cursor, viewport, renderer)
        })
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
        let state = tree.state.downcast_ref::<Growing>();
        let at = layout.bounds();
        let (bounds, r, p, shown) = self.drawn(state, at);
        let moving = state.morph.is_some_and(|m| m.is_moving());
        let coat = self.coat;
        let border = if self.notch {
            let radius = cosmic::iced::border::Radius { top_left: 0.0, top_right: 0.0, bottom_right: r, bottom_left: r };
            Border { radius, ..coat.border }
        } else {
            Border { radius: r.into(), ..coat.border }
        };
        // The handle has no shadow; the pill's comes with it.
        let shadow = Shadow {
            color: Color { a: coat.shadow.color.a * p, ..coat.shadow.color },
            offset: coat.shadow.offset * p,
            blur_radius: coat.shadow.blur_radius * p,
        };
        let rest = renderer::Quad::default();
        renderer.fill_quad(renderer::Quad { bounds, border, shadow, snap: rest.snap && !moving }, Background::Color(coat.bg));
        let Some(content) = layout.children().next().filter(|_| shown > 0.0) else { return };
        if state.morph.is_none() {
            self.content.as_widget().draw(&tree.children[0], renderer, theme, style, content, cursor, viewport);
            return;
        }
        let Some(clip) = bounds.intersection(viewport).filter(|c| c.width > 1.0 && c.height > 1.0) else { return };
        // In the middle of the capsule, as it grows.
        let by = Vector::new(bounds.center_x() - at.center_x(), bounds.center_y() - at.center_y());
        renderer.with_layer(clip, |renderer| {
            renderer::Renderer::with_translation(renderer, by, |renderer| {
                renderer::Renderer::with_opacity(renderer, shown, |renderer| {
                    let seen = Rectangle { x: clip.x - by.x, y: clip.y - by.y, ..clip };
                    self.content.as_widget().draw(&tree.children[0], renderer, theme, style, content, cursor, &seen);
                });
            });
        });
    }
}

impl<M: Clone> PillGrow<'_, M> {
    /// Moves on to the frame at `now`; `true` while it wants another.
    fn step(&self, state: &mut Growing, now: Instant, rest: Pill, content: f32, shell: &mut Shell<'_, M>) -> bool {
        let fresh = std::mem::take(&mut state.fresh);
        if !self.animated {
            if self.leaving && !state.told_gone {
                state.told_gone = true;
                shell.publish(self.on_gone.clone());
            }
            state.morph = None;
            return false;
        }
        let feel = || Feel::pill(self.physics);
        match &mut state.morph {
            None if self.leaving => {
                let mut morph = Morph::grown(rest, feel());
                morph.close(handle(self.notch));
                state.morph = Some(morph);
            }
            None if fresh && self.grow_at.is_some_and(|at| now.saturating_duration_since(at) < GROWS_FOR) => state.morph = Some(Morph::grow(handle(self.notch), rest, feel(), true)),
            None => return false,
            Some(morph) if self.leaving && morph.is_open() => morph.close(handle(self.notch)),
            Some(morph) if !self.leaving && !morph.is_open() => {
                morph.set_feel(feel());
                morph.regrow(rest);
                state.told_gone = false;
            }
            Some(morph) if morph.is_open() => morph.retarget(rest),
            Some(_) => {}
        }
        let Some(morph) = state.morph.as_mut() else { return false };
        let told = morph.advance(now, content);
        if super::trace::on() {
            let shape = morph.shape(content);
            super::trace::mark(
                "pill",
                format_args!(
                    "{:.3} p={:.4} w={:.2} h={:.2} told={told:?} dt={:.6}",
                    super::trace::ms(now),
                    shape.p,
                    shape.w,
                    shape.h,
                    morph.stepped()
                ),
            );
            if matches!(told, Some(Told::Settled | Told::Collapsed)) {
                super::trace::flush();
            }
        }
        match told {
            Some(Told::Collapsed) if !state.told_gone => {
                state.told_gone = true;
                shell.publish(self.on_gone.clone());
            }
            Some(Told::Settled) if !self.leaving => {
                state.morph = None;
                return false;
            }
            _ => {}
        }
        state.morph.is_some_and(|m| m.is_moving())
    }
}

impl<'a, M: Clone + 'a> From<PillGrow<'a, M>> for Element<'a, M> {
    fn from(pill: PillGrow<'a, M>) -> Self {
        Element::new(pill)
    }
}
