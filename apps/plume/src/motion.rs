// SPDX-License-Identifier: GPL-3.0-or-later
//! Self-driving 60/120 FPS GPU motion primitives for Plume, modeled on LumeOS's
//! `lume-bar` `PopoverMotion` (`renderer.with_translation` + `renderer.with_opacity`).
//!
//! Keeps `scale = 1.0` at all times so text and SVG icons remain razor-sharp with
//! zero re-rasterization artifacts and 0% CPU usage once settled.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use cosmic::iced::core::layout::{Limits, Node};
use cosmic::iced::core::renderer::Renderer as _;
use cosmic::iced::core::{
    Clipboard, Layout, Length, Rectangle, Shell, Size, Vector, Widget, mouse, overlay,
    widget::tree,
};
use cosmic::iced::{Event, window};
use cosmic::Element;

/// Preset motion profiles matching LumeOS's restrained, bounce-free Tahoe motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionKind {
    /// Whole overlay entrance/exit (subtle vertical glide + smooth dissolve).
    Overlay,
    /// Detached Insights card expanding below / collapsing into the pill.
    Card,
    /// Floating popover opening down from header (Settings).
    PopoverDown,
    /// Floating popover opening up from composer (Model / Effort pickers).
    PopoverUp,
    /// Proactive Meeting Detected banner below the pill.
    Banner,
    /// Crisp subtle cross-fade when switching card tabs.
    TabSwitch,
}

impl MotionKind {
    fn enter_offset_y(self) -> f32 {
        match self {
            Self::Overlay => -8.0,
            Self::Card => -12.0,
            Self::PopoverDown => -8.0,
            Self::PopoverUp => 8.0,
            Self::Banner => -8.0,
            Self::TabSwitch => 4.0,
        }
    }

    fn exit_offset_y(self) -> f32 {
        match self {
            Self::Overlay => -8.0,
            Self::Card => -10.0,
            Self::PopoverDown => -6.0,
            Self::PopoverUp => 6.0,
            Self::Banner => -6.0,
            Self::TabSwitch => 0.0,
        }
    }

    fn open_duration_secs(self) -> f32 {
        match self {
            Self::Overlay => 0.19,
            Self::Card => 0.21,
            Self::PopoverDown | Self::PopoverUp => 0.17,
            Self::Banner => 0.19,
            Self::TabSwitch => 0.12,
        }
    }

    fn close_duration_secs(self) -> f32 {
        match self {
            Self::Overlay => 0.13,
            Self::Card => 0.145,
            Self::PopoverDown | Self::PopoverUp => 0.115,
            Self::Banner => 0.12,
            Self::TabSwitch => 0.0,
        }
    }
}

/// Shared analytical state for a single GPU motion track (vertical slide + opacity).
pub struct MotionTrack {
    kind: MotionKind,
    animated: bool,
    /// When `None` and not closing, starts lazily on the first rendered frame.
    open_started: Cell<Option<Instant>>,
    /// `(start_time, start_y, start_opacity)` when smoothly reversing into close.
    close_started: Cell<Option<(Instant, f32, f32)>>,
    /// One-shot flag so `on_close_done` is emitted exactly once per close cycle.
    close_notified: Cell<bool>,
    /// Start `(y, opacity)` for mid-flight open reversal.
    open_from: Cell<(f32, f32)>,
}

impl MotionTrack {
    /// Creates a new track starting an open animation on its first rendered frame
    /// (ideal for newly mapped layer surfaces so Wayland mapping never eats frames).
    pub fn open_on_first_frame(kind: MotionKind, animated: bool) -> Rc<Self> {
        Rc::new(Self {
            kind,
            animated,
            open_started: Cell::new(None),
            close_started: Cell::new(None),
            close_notified: Cell::new(false),
            open_from: Cell::new((kind.enter_offset_y(), 0.06)),
        })
    }

    /// Creates a new track already settled at full visibility `(y = 0, opacity = 1)`.
    pub fn settled(kind: MotionKind, animated: bool) -> Rc<Self> {
        Rc::new(Self {
            kind,
            animated,
            open_started: Cell::new(Some(Instant::now() - std::time::Duration::from_secs(1))),
            close_started: Cell::new(None),
            close_notified: Cell::new(false),
            open_from: Cell::new((0.0, 1.0)),
        })
    }

    /// Starts (or smoothly reverses into) an open animation immediately from the current pose.
    pub fn open_now(&self) {
        let now = Instant::now();
        let (y0, op0) = if self.close_started.get().is_some() {
            let (y, op, _) = self.eval(now);
            (y, op.max(0.06))
        } else {
            (self.kind.enter_offset_y(), 0.06)
        };
        self.close_started.set(None);
        self.close_notified.set(false);
        self.open_from.set((y0, op0));
        self.open_started.set(Some(now));
    }

    /// Re-arms the track to animate open on the next painted frame (used when mapping a surface).
    pub fn arm_first_frame(&self) {
        self.close_started.set(None);
        self.close_notified.set(false);
        self.open_from.set((self.kind.enter_offset_y(), 0.04));
        self.open_started.set(None);
    }

    /// Starts (or continues) a smooth close animation from the current pose.
    pub fn close_now(&self) {
        if self.close_started.get().is_some() {
            return;
        }
        let now = Instant::now();
        let (y, op, _) = self.eval(now);
        self.close_notified.set(false);
        self.close_started.set(Some((now, y, op)));
    }

    pub fn is_closing(&self) -> bool {
        self.close_started.get().is_some()
    }

    /// Evaluates `(offset_y, opacity, still_animating)` analytically at `now`.
    pub fn eval(&self, now: Instant) -> (f32, f32, bool) {
        if !self.animated {
            return if self.close_started.get().is_some() {
                (0.0, 0.0, false)
            } else {
                (0.0, 1.0, false)
            };
        }

        if let Some((t0, y0, op0)) = self.close_started.get() {
            let dur = self.kind.close_duration_secs();
            if dur <= 0.001 {
                return (0.0, 0.0, false);
            }
            let t = now.saturating_duration_since(t0).as_secs_f32();
            let u = (t / dur).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - u).powi(3);
            let target_y = self.kind.exit_offset_y();
            let y = y0 + (target_y - y0) * ease;
            let op = (op0 * (1.0 - ease)).clamp(0.0, 1.0);
            return (y, op, u < 1.0 && op > 0.008);
        }

        let Some(t0) = self.open_started.get() else {
            let (y0, op0) = self.open_from.get();
            return (y0, op0, true);
        };

        let t = now.saturating_duration_since(t0).as_secs_f32();
        let dur = self.kind.open_duration_secs();
        if t >= dur {
            return (0.0, 1.0, false);
        }

        let (y0, op0) = self.open_from.get();
        let u = (t / dur).clamp(0.0, 1.0);
        // Critically damped spring curve (smooth settle, zero bounce/wobble).
        let bare = |x: f32| 1.0 - (1.0 + 7.5 * x) * (-7.5 * x).exp();
        let p = (bare(u) / bare(1.0)).clamp(0.0, 1.0);
        let y = y0 * (1.0 - p);
        // Fast initial opacity lift so frosted glass never appears as a blank blur box.
        let op_ease = 1.0 - (1.0 - u).powi(3);
        let op = (op0 + (1.0 - op0) * op_ease).clamp(0.0, 1.0);
        (y, op, true)
    }

    fn take_close_finished(&self, now: Instant) -> bool {
        if self.close_started.get().is_none() || self.close_notified.get() {
            return false;
        }
        let (_, _, active) = self.eval(now);
        if !active {
            self.close_notified.set(true);
            true
        } else {
            false
        }
    }
}

/// Smooth GPU opacity interpolator (used for Ghost click-through 1.0 <-> 0.46 transitions).
pub struct OpacityTrack {
    animated: bool,
    from: Cell<f32>,
    target: Cell<f32>,
    started: Cell<Option<Instant>>,
    duration_secs: f32,
}

impl OpacityTrack {
    pub fn new(initial: f32, animated: bool, duration_secs: f32) -> Rc<Self> {
        Rc::new(Self {
            animated,
            from: Cell::new(initial),
            target: Cell::new(initial),
            started: Cell::new(None),
            duration_secs,
        })
    }

    pub fn set_target(&self, next: f32) {
        if (self.target.get() - next).abs() < 0.001 {
            return;
        }
        let now = Instant::now();
        let (cur, _) = self.eval(now);
        self.from.set(cur);
        self.target.set(next);
        self.started.set(Some(now));
    }

    pub fn eval(&self, now: Instant) -> (f32, bool) {
        let target = self.target.get();
        if !self.animated {
            return (target, false);
        }
        let Some(t0) = self.started.get() else {
            return (target, false);
        };
        let t = now.saturating_duration_since(t0).as_secs_f32();
        let u = (t / self.duration_secs).clamp(0.0, 1.0);
        if u >= 1.0 {
            self.started.set(None);
            return (target, false);
        }
        let ease = 1.0 - (1.0 - u).powi(3);
        let v = self.from.get() + (target - self.from.get()) * ease;
        (v.clamp(0.0, 1.0), true)
    }
}

/// Wraps `content` in a VSync-driven GPU slide + opacity container.
pub fn motion<'a, M: Clone + 'a>(
    content: impl Into<Element<'a, M>>,
    track: Rc<MotionTrack>,
    on_close_done: Option<M>,
) -> Element<'a, M> {
    Element::new(MotionWidget {
        content: content.into(),
        track,
        opacity_track: None,
        on_close_done,
    })
}

/// Wraps `content` in a VSync-driven GPU opacity + slide container combined with an
/// independent `OpacityTrack` (e.g. Ghost mode 1.0 <-> 0.46 fade).
pub fn motion_with_opacity<'a, M: Clone + 'a>(
    content: impl Into<Element<'a, M>>,
    track: Rc<MotionTrack>,
    opacity_track: Rc<OpacityTrack>,
    on_close_done: Option<M>,
) -> Element<'a, M> {
    Element::new(MotionWidget {
        content: content.into(),
        track,
        opacity_track: Some(opacity_track),
        on_close_done,
    })
}

struct MotionWidget<'a, M> {
    content: Element<'a, M>,
    track: Rc<MotionTrack>,
    opacity_track: Option<Rc<OpacityTrack>>,
    on_close_done: Option<M>,
}

impl<M: Clone> Widget<M, cosmic::Theme, cosmic::Renderer> for MotionWidget<'_, M> {
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<tree::Tree> {
        self.content.as_widget().children()
    }

    fn diff(&mut self, tree: &mut tree::Tree) {
        self.content.as_widget_mut().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut tree::Tree, renderer: &cosmic::Renderer, limits: &Limits) -> Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut tree::Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::core::widget::Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut tree::Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        if matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            let now = Instant::now();
            if self.track.animated
                && self.track.open_started.get().is_none()
                && self.track.close_started.get().is_none()
            {
                self.track.open_started.set(Some(now));
            }
            let (_, _, mut active) = self.track.eval(now);
            if let Some(op_track) = &self.opacity_track {
                let (_, op_active) = op_track.eval(now);
                active = active || op_active;
            }
            if active {
                shell.request_redraw();
            } else if self.track.take_close_finished(now)
                && let Some(msg) = self.on_close_done.clone()
            {
                shell.publish(msg);
            }
        }
        self.content.as_widget_mut().update(
            tree,
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &tree::Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &tree::Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &cosmic::iced::core::renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let now = Instant::now();
        if self.track.animated
            && self.track.open_started.get().is_none()
            && self.track.close_started.get().is_none()
        {
            self.track.open_started.set(Some(now));
        }
        let (y, base_opacity, active) = self.track.eval(now);
        let extra_opacity = self
            .opacity_track
            .as_ref()
            .map(|t| t.eval(now).0)
            .unwrap_or(1.0);
        let opacity = (base_opacity * extra_opacity).clamp(0.0, 1.0);
        if opacity <= 0.005 {
            return;
        }
        let draw_inner = |renderer: &mut cosmic::Renderer| {
            if !active && y.abs() < 0.05 {
                self.content
                    .as_widget()
                    .draw(tree, renderer, theme, style, layout, cursor, viewport);
            } else {
                let vp = viewport.expand(24.0);
                renderer.with_translation(Vector::new(0.0, y), |renderer| {
                    self.content
                        .as_widget()
                        .draw(tree, renderer, theme, style, layout, cursor, &vp);
                });
            }
        };
        if opacity >= 0.995 {
            draw_inner(renderer);
        } else {
            renderer.with_opacity(opacity, draw_inner);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut tree::Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let (y, _, _) = self.track.eval(Instant::now());
        self.content.as_widget_mut().overlay(
            tree,
            layout,
            renderer,
            viewport,
            translation + Vector::new(0.0, y),
        )
    }
}
