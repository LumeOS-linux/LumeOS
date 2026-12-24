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
    /// Its border is a physical pixel, whatever the scale: the glass's rim.
    pub hairline: bool,
}

/// The dormant handle's fill (`idle_pill.rs`): opaque.
fn handle_bg(coat: Color) -> Color {
    if crate::surfaces::kit::nevoa() { Color { a: 1.0, ..coat } } else { super::glass::Handle::TODAY.fill }
}

pub(crate) struct PillGrow<'a, M> {
    pub id: Id,
    /// What the pill shows, padded, without a background of its own.
    pub content: Element<'a, M>,
    pub coat: PillCoat,
    /// It is the island's Liquid Glass (F73): a lens of lume-comp's under it,
    /// in its shape on every frame.
    pub lens: bool,
    /// Its glass's tone (0 light, 1 dark): the light of its edge.
    pub tone: f32,
    /// Hanging from the screen's edge, not floating in the bar.
    pub notch: bool,
    /// When it started to show: new since then, it grows out of the handle.
    pub grow_at: Option<Instant>,
    /// What it shows is gone: it goes back into the handle, and says so.
    pub leaving: bool,
    /// How wide what takes its place is laid out once it is gone: what is beside
    /// it goes there along with it.
    pub gone_w: f32,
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
    /// It goes from where it was to where it is, and what is beside it as well.
    slides: bool,
    beside: Option<Beside>,
}

/// What is beside the pill goes along with its edges as it moves: at the pace
/// of each, from where it is to where it is to be. Next to the handle that is
/// farther from it than from the pill: there is the room the handle wakes in.
#[derive(Clone, Copy)]
struct Beside {
    leaving: bool,
    /// The pill as laid out, and how far off its edges are what is beside them.
    at: Rectangle,
    off: [f32; 2],
    /// How far off its edges the pill is to end drawn, and what is beside it.
    ends: [[f32; 2]; 2],
    /// How far it goes as the edge goes one pixel.
    pace: [f32; 2],
}

/// How far the left and the right edge of `drawn` are from those of `at`.
fn off(drawn: Rectangle, at: Rectangle) -> [f32; 2] {
    [drawn.x - at.x, drawn.x + drawn.width - at.x - at.width]
}

/// A pill new this long after it started to show grows; later, it is a new
/// window of the bar (another display, the island gone) and is there at once.
/// The bar keeps the moment (`grow_at`) just as long.
pub(crate) const GROWS_FOR: Duration = Duration::from_millis(400);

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
        super::glass::bar_pill_is((!self.leaving).then_some(content.size().width));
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
            let dx = at.center_x() - viewport.center_x();
            super::glass::bar_pill_at(dx, viewport.width);
            let from = super::glass::slides_from(dx, at.width).map(|(was, w)| Pill { w, dx: was - dx, ..self.rest(at.size()) });
            let rest = self.rest(at.size());
            let state = tree.state.downcast_mut::<Growing>();
            if let Some(from) = from {
                self.slide(state, from);
            }
            self.sets_off(state, at);
            let moving = self.step(state, *now, rest, at.height, shell);
            super::glass::edges_are_off(self.beside(state, at).into());
            // The island folded back into it: it takes over from the island's.
            if (self.lens && super::glass::bar_frame(*now)) || moving {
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
        // While it takes over from the island's pill, over the very place.
        let share = if self.lens { super::glass::bar_share() } else { 1.0 };
        let width = if coat.hairline { lume_ui::frame::physical_px(style.scale_factor as f32) } else { coat.border.width };
        let border = if self.notch {
            let radius = cosmic::iced::border::Radius { top_left: 0.0, top_right: 0.0, bottom_right: r, bottom_left: r };
            Border { radius, width, ..coat.border }
        } else {
            Border { radius: r.into(), width, ..coat.border }
        };
        // Glass, it grows out of the opaque handle and goes back into it: the
        // handle's fill while it is one, the card's once grown, so that
        // neither takes the other's place at once.
        let bg = if self.lens { super::glass::mix(handle_bg(coat.bg), coat.bg, p) } else { coat.bg };
        let bg = super::glass::part_of(bg, share);
        let border = Border { color: super::glass::part_of(border.color, share), ..border };
        // The handle has no shadow; the pill's comes with it.
        let mut shadow = Shadow {
            color: Color { a: coat.shadow.color.a * p, ..coat.shadow.color },
            offset: coat.shadow.offset * p,
            blur_radius: coat.shadow.blur_radius * p,
        };
        shadow.color = super::glass::part_of(shadow.color, share);
        let rest = renderer::Quad::default();
        renderer.fill_quad(renderer::Quad { bounds, border, shadow, snap: rest.snap && !moving }, Background::Color(bg));
        if self.lens {
            // Captured in a band of the bar that stays as it is while the pill
            // grows, swells and says another thing inside it.
            super::glass::set_lens(super::glass::pill_area(at, self.notch), bounds, r, self.notch);
            super::glass::trade();
            let scale = style.scale_factor as f32;
            super::glass::draw_edge(renderer, bounds, r, self.notch, self.tone, scale, moving, p * share);
        }
        let Some(content) = layout.children().next().filter(|_| shown > 0.0) else { return };
        if state.morph.is_none() {
            let draw = |renderer: &mut cosmic::Renderer| {
                self.content.as_widget().draw(&tree.children[0], renderer, theme, style, content, cursor, viewport);
            };
            if share < 1.0 {
                renderer::Renderer::with_opacity(renderer, super::glass::ink_part(share), draw);
            } else {
                draw(renderer);
            }
            return;
        }
        let Some(clip) = bounds.intersection(viewport).filter(|c| c.width > 1.0 && c.height > 1.0) else { return };
        // In the middle of the capsule, as it grows.
        let by = Vector::new(bounds.center_x() - at.center_x(), bounds.center_y() - at.center_y());
        renderer.with_layer(clip, |renderer| {
            renderer::Renderer::with_translation(renderer, by, |renderer| {
                renderer::Renderer::with_opacity(renderer, shown * super::glass::ink_part(share), |renderer| {
                    let seen = Rectangle { x: clip.x - by.x, y: clip.y - by.y, ..clip };
                    self.content.as_widget().draw(&tree.children[0], renderer, theme, style, content, cursor, &seen);
                });
            });
        });
    }
}

impl<M: Clone> PillGrow<'_, M> {
    /// From `from` to where it is laid out now. Growing out of the handle, or
    /// going back into it, it has its way to go already.
    fn slide(&self, state: &mut Growing, from: Pill) {
        if self.animated && !self.leaving && self.grow_at.is_none() && state.morph.is_none() {
            state.morph = Some(Morph::grown(from, Feel::pill(self.physics)));
            state.slides = true;
        }
    }

    /// Before the frame moves it: what is beside it sets off when it does, and
    /// again, from where it is, when the pill turns or is laid out elsewhere.
    fn sets_off(&self, state: &mut Growing, at: Rectangle) {
        if self.leaving {
            state.slides = false;
        }
        let was = state.beside.take();
        if !self.animated {
            return;
        }
        let edges = off(self.drawn(state, at).0, at);
        let from = match was {
            Some(was) if was.leaving == self.leaving && was.at.x == at.x && was.at.width == at.width => {
                state.beside = Some(was);
                return;
            }
            Some(was) => [was.at.x + was.off[0] - at.x, was.at.x + was.at.width + was.off[1] - at.x - at.width],
            None if state.slides => edges,
            None if self.leaving => [0.0, 0.0],
            None => return,
        };
        let ends = if self.leaving {
            [handle(self.notch).w, self.gone_w].map(|w| [(at.width - w) / 2.0, (w - at.width) / 2.0])
        } else {
            [[0.0; 2]; 2]
        };
        let pace = [0, 1].map(|i| {
            let way = edges[i] - ends[0][i];
            if way.abs() < 0.5 { 1.0 } else { (from[i] - ends[1][i]) / way }
        });
        state.beside = Some(Beside { leaving: self.leaving, at, off: from, ends, pace });
    }

    /// How far off its place what is beside each edge is on this frame.
    fn beside(&self, state: &mut Growing, at: Rectangle) -> [f32; 2] {
        if state.morph.is_none() {
            state.slides = false;
            state.beside = None;
        }
        let edges = off(self.drawn(state, at).0, at);
        let Some(beside) = &mut state.beside else { return [0.0, 0.0] };
        beside.off = [0, 1].map(|i| beside.ends[1][i] + beside.pace[i] * (edges[i] - beside.ends[0][i]));
        beside.off
    }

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
        }
        // At rest on the pill, however it got there (a settle on the second
        // frame is told as seen; a regrow that found it there tells nothing):
        // it is drawn as laid out again, with no layer of its own.
        let grown = !self.leaving && morph.is_open() && !morph.is_moving();
        if matches!(told, Some(Told::Collapsed)) || grown {
            super::trace::flush();
        }
        if matches!(told, Some(Told::Collapsed)) && !state.told_gone {
            state.told_gone = true;
            shell.publish(self.on_gone.clone());
        }
        if grown {
            state.morph = None;
            return false;
        }
        state.morph.is_some_and(|m| m.is_moving())
    }
}

impl<'a, M: Clone + 'a> From<PillGrow<'a, M>> for Element<'a, M> {
    fn from(pill: PillGrow<'a, M>) -> Self {
        Element::new(pill)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REST: Pill = Pill { w: 224.0, h: 32.0, r: 14.0, y: 0.0, dx: 0.0 };

    fn pill(leaving: bool, grow_at: Option<Instant>) -> PillGrow<'static, u8> {
        PillGrow {
            id: Id::unique(),
            content: cosmic::widget::Space::new().into(),
            coat: PillCoat { bg: Color::BLACK, border: Border::default(), shadow: Shadow::default(), hairline: false },
            lens: false,
            tone: 0.0,
            notch: true,
            grow_at,
            leaving,
            gone_w: 94.0,
            animated: true,
            physics: IslandPhysics::Ios,
            on_gone: 7,
        }
    }

    /// `n` frames of 60 Hz on `rest`: whether it wants another, and what it said.
    fn frames(p: &PillGrow<'_, u8>, state: &mut Growing, now: &mut Instant, rest: Pill, n: usize) -> (bool, Vec<u8>) {
        let mut said = Vec::new();
        let mut shell = Shell::new(&mut said);
        let mut more = false;
        for _ in 0..n {
            *now += Duration::from_micros(16_667);
            more = p.step(state, *now, rest, rest.h, &mut shell);
        }
        (more, said)
    }

    fn fresh() -> Growing {
        Growing { fresh: true, ..Growing::default() }
    }

    /// The width it is drawn at now (laid out `REST`).
    fn width(p: &PillGrow<'_, u8>, state: &Growing) -> f32 {
        p.drawn(state, Rectangle { x: 0.0, y: 0.0, width: REST.w, height: REST.h }).0.width
    }

    #[test]
    fn it_grows_out_of_the_handle_and_lets_its_morph_go_at_rest() {
        let mut now = Instant::now();
        let p = pill(false, Some(now));
        let mut state = fresh();
        assert_eq!(width(&p, &state), 54.0, "the handle, before its first frame");
        let (more, said) = frames(&p, &mut state, &mut now, REST, 1);
        assert!(more && state.morph.is_some() && width(&p, &state) > 54.0);
        let (more, said2) = frames(&p, &mut state, &mut now, REST, 60);
        assert!(!more && state.morph.is_none(), "at rest it is drawn as laid out, with no layer");
        assert!(said.is_empty() && said2.is_empty());
        assert_eq!(width(&p, &state), REST.w);
    }

    /// Something came beside it, or it says a longer thing: it goes there from
    /// where it was, in steps, and is let go of at rest.
    #[test]
    fn what_waited_makes_it_slide_and_not_jump() {
        let mut now = Instant::now();
        let p = pill(false, None);
        for from in [Pill { dx: 41.0, ..REST }, Pill { w: 131.0, dx: -20.0, ..REST }] {
            // New in the bar's row, as it is with one more beside it.
            let mut state = fresh();
            p.slide(&mut state, from);
            let edges = |state: &Growing| {
                let (b, ..) = p.drawn(state, Rectangle { x: 0.0, y: 0.0, width: REST.w, height: REST.h });
                [b.x, b.x + b.width - REST.w]
            };
            let middle = REST.w / 2.0;
            let was = [middle + from.dx - from.w / 2.0, middle + from.dx + from.w / 2.0 - REST.w];
            assert!(edges(&state).iter().zip(was).all(|(a, b)| (a - b).abs() < 0.01), "{:?} {was:?}", edges(&state));
            let (mut last, mut more) = (was, true);
            for n in 0..90 {
                more = frames(&p, &mut state, &mut now, REST, 1).0;
                let at = edges(&state);
                // The way it goes, a sixth of it in a frame at most.
                assert!(at.iter().zip(last).zip(was).all(|((a, b), way)| (a - b).abs() <= way.abs() / 6.0 + 0.1), "frame {n}: {last:?} {at:?}");
                last = at;
            }
            assert!(!more && state.morph.is_none() && last == [0.0, 0.0]);
        }
    }

    const AT: Rectangle = Rectangle { x: 400.0, y: 0.0, width: REST.w, height: REST.h };

    /// Frames of 60 Hz with the pill laid out at `at`: where the edges of the
    /// pill, and of what is beside it (its gap apart), are drawn on each.
    fn along(p: &PillGrow<'_, u8>, state: &mut Growing, now: &mut Instant, at: Rectangle, n: usize) -> Vec<[[f32; 2]; 2]> {
        let there = |off: [f32; 2]| [at.x + off[0], at.x + at.width + off[1]];
        (0..n)
            .map(|_| {
                p.sets_off(state, at);
                frames(p, state, now, p.rest(at.size()), 1);
                let beside = p.beside(state, at);
                [there(off(p.drawn(state, at).0, at)), there(beside)]
            })
            .collect()
    }

    /// Nothing beside it stays behind to jump next to the handle once it is gone.
    #[test]
    fn what_is_beside_it_goes_along_to_its_place_by_the_handle() {
        let mut now = Instant::now();
        let mut state = fresh();
        assert_eq!(along(&pill(false, None), &mut state, &mut now, AT, 3).last().unwrap()[1], [400.0, 624.0]);
        let path = along(&pill(true, None), &mut state, &mut now, AT, 60);
        let (mut last, mut gap) = ([400.0, 624.0], 0.0);
        for [edge, beside] in &path {
            assert!(beside[0] >= last[0] && beside[1] <= last[1], "one way only: {last:?} {beside:?}");
            assert!((beside[1] - last[1]).abs() < 18.0, "{last:?} {beside:?}");
            // The gap only widens, by the 20 px of room the handle wakes in, and
            // as much on either side.
            let wider = [edge[0] - beside[0], beside[1] - edge[1]];
            assert!((wider[0] - wider[1]).abs() < 0.01 && wider[0] >= gap - 0.01 && wider[0] <= 20.01, "{gap} {wider:?}");
            gap = wider[0];
            last = *beside;
        }
        assert!((gap - 20.0).abs() < 0.01, "{gap}");
        // In the middle, 512, the handle is laid out 94 wide.
        assert!((last[0] - 465.0).abs() < 0.01 && (last[1] - 559.0).abs() < 0.01, "{last:?}");
    }

    #[test]
    fn something_new_halfway_takes_what_is_beside_it_back_from_there() {
        let mut now = Instant::now();
        let mut state = fresh();
        let went = along(&pill(true, None), &mut state, &mut now, AT, 6);
        let mut last = went.last().unwrap()[1];
        assert!(last[1] < 600.0, "well on its way: {last:?}");
        // What came is wider than what went.
        let wider = Rectangle { x: 380.0, width: 264.0, ..AT };
        for [edge, beside] in along(&pill(false, None), &mut state, &mut now, wider, 60) {
            assert!((beside[0] - last[0]).abs() < 18.0 && (beside[1] - last[1]).abs() < 18.0, "{last:?} {beside:?}");
            assert!(beside[0] <= edge[0] + 0.01 && beside[1] >= edge[1] - 0.01, "never over the pill");
            last = beside;
        }
        assert_eq!(last, [380.0, 644.0]);
        assert!(state.beside.is_none() && state.morph.is_none());
    }

    #[test]
    fn a_pill_new_after_the_moment_is_there_at_once() {
        let mut now = Instant::now();
        let p = pill(false, Some(now - GROWS_FOR - Duration::from_millis(1)));
        let mut state = fresh();
        let (more, _) = frames(&p, &mut state, &mut now, REST, 1);
        assert!(!more && state.morph.is_none());
        assert_eq!(width(&p, &state), REST.w);
    }

    #[test]
    fn stopped_halfway_it_goes_back_from_where_it_is_and_says_so_once() {
        let mut now = Instant::now();
        let mut state = fresh();
        frames(&pill(false, Some(now)), &mut state, &mut now, REST, 4);
        let halfway = width(&pill(false, None), &state);
        assert!(halfway > 54.0 && halfway < REST.w);
        let leaving = pill(true, None);
        let (_, said) = frames(&leaving, &mut state, &mut now, REST, 1);
        assert!(said.is_empty());
        // It keeps the speed it had for a moment (a frame's travel), and does
        // not jump to the whole pill or the handle.
        let next = width(&leaving, &state);
        assert!((next - halfway).abs() < 25.0 && next < REST.w, "{halfway} → {next}");
        let (more, said) = frames(&leaving, &mut state, &mut now, REST, 60);
        assert_eq!(said, vec![7], "gone, told once");
        assert!(!more);
        assert_eq!(width(&leaving, &state), 54.0);
        let (_, said) = frames(&leaving, &mut state, &mut now, REST, 3);
        assert!(said.is_empty());
    }

    #[test]
    fn back_on_the_way_out_it_grows_again_and_lets_go_at_rest() {
        let mut now = Instant::now();
        let mut state = fresh();
        frames(&pill(false, Some(now)), &mut state, &mut now, REST, 60);
        assert!(state.morph.is_none());
        // Stops: it shrinks from the pill at rest...
        frames(&pill(true, None), &mut state, &mut now, REST, 5);
        let shrunk = width(&pill(true, None), &state);
        assert!(shrunk < REST.w && shrunk > 54.0);
        // ...and starts again before it is gone: back from there.
        let (_, said) = frames(&pill(false, None), &mut state, &mut now, REST, 1);
        assert!(said.is_empty() && state.morph.is_some());
        let (more, said) = frames(&pill(false, None), &mut state, &mut now, REST, 60);
        assert!(!more && said.is_empty() && state.morph.is_none());
        assert_eq!(width(&pill(false, None), &state), REST.w);
    }

    #[test]
    fn at_rest_with_nothing_told_settled_it_still_lets_go() {
        // A morph already on the pill (a regrow that found it there): nothing
        // travels, so it is never told settled; its second frame is told seen.
        // Before, it was kept for good, drawn through a layer of its own.
        let mut now = Instant::now();
        let p = pill(false, None);
        let mut state = Growing { morph: Some(Morph::grown(REST, Feel::pill(IslandPhysics::Ios))), ..Growing::default() };
        let (more, _) = frames(&p, &mut state, &mut now, REST, 1);
        assert!(more && state.morph.is_some(), "the first frame of a morph is never its last");
        let (more, _) = frames(&p, &mut state, &mut now, REST, 1);
        assert!(!more && state.morph.is_none());
    }
}
