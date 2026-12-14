//! Animated toggle switch (`SettingsSwitch.qml`), driven without timers.
//!
//! Knob travel and track colour blend animate on `anim::BASE` with
//! `anim::ease::out_cubic`. The widget stores only its transition start instant
//! in the iced tree state and calls `shell.request_redraw()` exclusively while
//! the knob is moving—zero wakeups at idle.

use std::time::Instant;

use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse};
use cosmic::iced::{
    Background, Border, Color, Event, Length, Rectangle, Shadow, Size, Vector, touch, window,
};
use cosmic::Element;

use crate::anim;
use crate::palette::{self, Palette};

use crate::tokens::switch as t;
// The sizes, in `tokens::switch` (and there, every other value drawn here).
pub use t::{COMPACT_SIZE, MINI_SIZE, NORMAL_SIZE, TAHOE_KNOB, TAHOE_MINI_KNOB, TAHOE_MINI_SIZE, TAHOE_SIZE};
use t::{KNOB_INSET, TAHOE_PRESS_STRETCH};

/// Creates an animated LumeOS / Tahoe toggle switch (`38 × 20` pill track,
/// `22 × 16` capsule knob) matching `.mac-switch` in `docs/topbar-tahoe.html`.
pub fn switch<'a, M: Clone + 'static>(
    value: bool,
    on_toggle: impl Fn(bool) -> M + 'a,
    palette: Palette,
) -> Switch<'a, M> {
    Switch {
        value,
        on_toggle: Some(Box::new(on_toggle)),
        palette,
        width: TAHOE_SIZE.0,
        height: TAHOE_SIZE.1,
        animated: true,
        tahoe: true,
        mini: false,
    }
}

/// Custom widget implementing `SettingsSwitch.qml` with on-demand frame redraws.
#[allow(missing_debug_implementations)]
pub struct Switch<'a, M> {
    value: bool,
    on_toggle: Option<Box<dyn Fn(bool) -> M + 'a>>,
    palette: Palette,
    width: f32,
    height: f32,
    animated: bool,
    tahoe: bool,
    mini: bool,
}

impl<'a, M: Clone + 'static> Switch<'a, M> {
    /// Uses the compact popover size (`SettingsSwitch.qml`: `onGlass`, 30 × 17).
    #[must_use]
    pub fn compact(mut self) -> Self {
        if !self.tahoe {
            (self.width, self.height) = COMPACT_SIZE;
        }
        self
    }

    /// macOS Tahoe's switch: a capsule knob on a 36 × 16 track, Settings' one
    /// size for rows and popovers alike (`compact` keeps it; `mini` scales it).
    /// The round `SettingsSwitch.qml` stays the default until it is in use.
    #[must_use]
    pub fn tahoe(mut self) -> Self {
        self.tahoe = true;
        (self.width, self.height) = if self.mini { TAHOE_MINI_SIZE } else { TAHOE_SIZE };
        self
    }

    /// Uses the mini menu-row size (`SettingsSwitch.qml`: `mini`, 26 × 15).
    #[must_use]
    pub fn mini(mut self) -> Self {
        self.mini = true;
        (self.width, self.height) = if self.tahoe { TAHOE_MINI_SIZE } else { MINI_SIZE };
        self
    }

    /// Disables user interaction and dims the control.
    #[must_use]
    pub fn disabled(mut self) -> Self {
        self.on_toggle = None;
        self
    }

    /// Enables or disables knob travel animation (default `true`).
    #[must_use]
    pub fn animated(mut self, animated: bool) -> Self {
        self.animated = animated;
        self
    }

    /// Consumes the widget and returns it as an [`Element`].
    pub fn view(self) -> Element<'a, M> {
        self.into()
    }
}

#[derive(Debug)]
struct SwitchState {
    last_value: bool,
    from: f32,
    to: f32,
    started: Option<Instant>,
    hovered: bool,
    pressed: bool,
}

impl SwitchState {
    fn new(value: bool) -> Self {
        let p = if value { 1.0 } else { 0.0 };
        Self { last_value: value, from: p, to: p, started: None, hovered: false, pressed: false }
    }

    /// Current eased knob position in `0.0..=1.0` at `now`.
    fn progress(&self, now: Instant) -> f32 {
        let Some(start) = self.started else {
            return self.to;
        };
        let dur_ms = anim::BASE as f32;
        if dur_ms <= 0.0 {
            return self.to;
        }
        let t = (now.saturating_duration_since(start).as_secs_f32() * 1000.0 / dur_ms)
            .clamp(0.0, 1.0);
        // `SettingsSwitch.qml`: `Easing.OutCubic`.
        let eased = anim::ease::out_cubic(t);
        self.from + (self.to - self.from) * eased
    }

    /// Starts (or reverses) the transition toward `target`.
    fn animate_to(&mut self, target: bool, now: Instant, animated: bool) {
        let cur = self.progress(now);
        self.last_value = target;
        self.to = if target { 1.0 } else { 0.0 };
        if !animated || (cur - self.to).abs() < 0.001 {
            self.from = self.to;
            self.started = None;
        } else {
            self.from = cur;
            self.started = Some(now);
        }
    }

    /// Advances the animation on a redraw tick; returns `true` while still running.
    fn tick(&mut self, now: Instant) -> bool {
        let Some(start) = self.started else {
            return false;
        };
        if now.saturating_duration_since(start) >= anim::ms(anim::BASE) {
            self.from = self.to;
            self.started = None;
            false
        } else {
            true
        }
    }
}

fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

impl<M: Clone + 'static> Widget<M, cosmic::Theme, cosmic::Renderer> for Switch<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SwitchState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(SwitchState::new(self.value))
    }

    fn diff(&mut self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<SwitchState>();
        if state.last_value != self.value {
            state.animate_to(self.value, Instant::now(), self.animated);
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.width), Length::Fixed(self.height))
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &cosmic::Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(Size::new(self.width, self.height))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<SwitchState>();
        let bounds = layout.bounds();

        if state.last_value != self.value {
            state.animate_to(self.value, Instant::now(), self.animated);
            shell.request_redraw();
        }

        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                if state.tick(*now) {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let hovered = self.on_toggle.is_some() && cursor.is_over(bounds);
                if state.hovered != hovered {
                    state.hovered = hovered;
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.hovered {
                    state.hovered = false;
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if self.on_toggle.is_some() && cursor.is_over(bounds) {
                    state.pressed = true;
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let was_pressed = state.pressed;
                state.pressed = false;
                if was_pressed
                    && cursor.is_over(bounds)
                    && let Some(on_toggle) = self.on_toggle.as_ref()
                {
                    let next = !self.value;
                    shell.publish(on_toggle(next));
                    state.animate_to(next, Instant::now(), self.animated);
                    shell.request_redraw();
                    shell.capture_event();
                }
            }
            Event::Touch(touch::Event::FingerLifted { .. }) => {
                if cursor.is_over(bounds)
                    && let Some(on_toggle) = self.on_toggle.as_ref()
                {
                    let next = !self.value;
                    shell.publish(on_toggle(next));
                    state.animate_to(next, Instant::now(), self.animated);
                    shell.request_redraw();
                    shell.capture_event();
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        if self.on_toggle.is_some() && cursor.is_over(layout.bounds()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<SwitchState>();
        let bounds = layout.bounds();
        let p = self.palette;
        let enabled = self.on_toggle.is_some();
        let hovered = enabled && (state.hovered || cursor.is_over(bounds));
        let progress = state.progress(Instant::now());
        if self.tahoe {
            let knob = if self.mini { TAHOE_MINI_KNOB } else { TAHOE_KNOB };
            draw_tahoe(renderer, bounds, knob, progress, p, enabled, hovered, state.pressed);
            return;
        }

        // Track fill: `card.track` when off, `accent` when on, blended across travel.
        let mut track = lerp_color(p.card.track, p.accent, progress);
        if hovered {
            // `SettingsSwitch.qml`: hover brightens in dark / when on, darkens slightly in light off.
            track = if p.dark || progress > 0.5 {
                palette::over(track, Color::WHITE, t::HOVER_LIGHTEN)
            } else {
                palette::over(track, p.fg, t::HOVER_DARKEN)
            };
        }
        if !enabled {
            track = palette::over(p.card.bg, track, t::DISABLED_TRACK);
        }

        // Hairline rim (`SettingsSwitch.qml`: `Theme.hairline` = 0.5 px).
        let track_edge = palette::over(track, p.fg, t::TRACK_EDGE.get(p.dark));
        let track_radius = bounds.height / 2.0;

        renderer.fill_quad(
            renderer::Quad {
                bounds,
                border: Border { radius: track_radius.into(), width: t::EDGE_W, color: track_edge },
                ..renderer::Quad::default()
            },
            Background::Color(track),
        );

        // Round white knob inset by 2 px (`SettingsSwitch.qml`: `_inset: 2`).
        let knob_d = (bounds.height - KNOB_INSET * 2.0).max(0.0);
        let travel = (bounds.width - knob_d - KNOB_INSET * 2.0).max(0.0);
        let knob_bounds = Rectangle {
            x: bounds.x + KNOB_INSET + travel * progress,
            y: bounds.y + KNOB_INSET,
            width: knob_d,
            height: knob_d,
        };
        let knob_fill = if enabled {
            Color::WHITE
        } else {
            palette::over(p.card.bg, Color::WHITE, t::DISABLED_KNOB)
        };
        let knob_edge = palette::over(knob_fill, p.fg, t::KNOB_EDGE);
        let knob_shadow = Shadow {
            // Derived from `palette.card.shadow` (`SettingsSwitch.qml`: 0.25 dark / 0.12 light).
            color: Color { a: t::KNOB_SHADOW.get(p.dark), ..p.card.shadow },
            offset: Vector::new(0.0, t::KNOB_SHADOW_Y),
            blur_radius: t::KNOB_SHADOW_BLUR,
        };

        renderer.fill_quad(
            renderer::Quad {
                bounds: knob_bounds,
                border: Border { radius: (knob_d / 2.0).into(), width: t::EDGE_W, color: knob_edge },
                shadow: knob_shadow,
                ..renderer::Quad::default()
            },
            Background::Color(knob_fill),
        );
    }
}

/// The off track (and the slider's empty part): Settings' grey, black 10 % over a light card (#DEDEDE on
/// white-ish), white 13 % over a dark one (73,75,78 on 43,46,49).
pub(crate) fn tahoe_grey(p: &Palette) -> Color {
    tahoe_off(p)
}

fn tahoe_off(p: &Palette) -> Color {
    if p.dark {
        palette::over(p.card.bg, Color::WHITE, t::TAHOE_OFF.dark)
    } else {
        palette::over(p.card.bg, Color::BLACK, t::TAHOE_OFF.light)
    }
}

/// Where the knob sits: inset as measured, travelling `progress` of the way,
/// stretched toward its travel while pressed.
fn tahoe_knob(bounds: Rectangle, knob: (f32, f32), progress: f32, pressed: bool) -> Rectangle {
    let inset = (bounds.height - knob.1) / 2.0;
    let stretch = if pressed { TAHOE_PRESS_STRETCH } else { 0.0 };
    let w = knob.0 + stretch;
    let travel = (bounds.width - w - inset * 2.0).max(0.0);
    Rectangle { x: bounds.x + inset + travel * progress, y: bounds.y + inset, width: w, height: knob.1 }
}

#[allow(clippy::too_many_arguments)]
fn draw_tahoe(
    renderer: &mut cosmic::Renderer,
    bounds: Rectangle,
    knob: (f32, f32),
    progress: f32,
    p: Palette,
    enabled: bool,
    hovered: bool,
    pressed: bool,
) {
    let mut track = lerp_color(tahoe_off(&p), p.accent, progress);
    if hovered {
        track = if p.dark || progress > 0.5 {
            palette::over(track, Color::WHITE, t::TAHOE_HOVER_LIGHTEN)
        } else {
            palette::over(track, Color::BLACK, t::TAHOE_HOVER_DARKEN)
        };
    }
    if !enabled {
        track = palette::over(p.card.bg, track, t::DISABLED_TRACK);
    }
    let track_edge = if progress > 0.5 {
        Color::from_rgba(1.0, 1.0, 1.0, 0.18)
    } else if p.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.09)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.08)
    };
    renderer.fill_quad(
        renderer::Quad {
            bounds,
            border: Border { radius: (bounds.height / 2.0).into(), width: 0.75, color: track_edge },
            ..renderer::Quad::default()
        },
        Background::Color(track),
    );
    let k = tahoe_knob(bounds, knob, progress, pressed);
    let fill = if !enabled {
        palette::over(p.card.bg, Color::WHITE, t::DISABLED_KNOB)
    } else if pressed {
        // Signature Tahoe Liquid Glass translucent pill stretch on press.
        Color::from_rgba(1.0, 1.0, 1.0, 0.72)
    } else {
        Color::WHITE
    };
    let knob_edge = if pressed {
        Color::from_rgba(1.0, 1.0, 1.0, 0.78)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.08)
    };
    renderer.fill_quad(
        renderer::Quad {
            bounds: k,
            border: Border { radius: (k.height / 2.0).into(), width: 0.75, color: knob_edge },
            // Soft drop shadow matching `.mac-switch::after` (`0 1.5px 4px rgba(0,0,0,0.22)`).
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, if p.dark { 0.34 } else { 0.22 }),
                offset: Vector::new(0.0, 1.5),
                blur_radius: 4.5,
            },
            ..renderer::Quad::default()
        },
        Background::Color(fill),
    );
}

impl<'a, M: Clone + 'static> From<Switch<'a, M>> for Element<'a, M> {
    fn from(s: Switch<'a, M>) -> Self {
        Element::new(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn pal(dark: bool) -> Palette {
        Palette::new(dark, Color::from_rgb8(0x33, 0x74, 0xEE), 1.0)
    }

    #[test]
    fn switch_animation_settles_and_stops_ticking() {
        let t0 = Instant::now();
        let mut s = SwitchState::new(false);
        assert_eq!(s.progress(t0), 0.0);
        assert!(!s.tick(t0));

        s.animate_to(true, t0, true);
        assert!(s.started.is_some());
        let mid = t0 + Duration::from_millis(anim::BASE / 2);
        assert!(s.tick(mid));
        let p_mid = s.progress(mid);
        assert!(p_mid > 0.5 && p_mid < 1.0, "OutCubic halfway should exceed 0.5, got {p_mid}");

        let end = t0 + Duration::from_millis(anim::BASE);
        assert!(!s.tick(end));
        assert!(s.started.is_none());
        assert_eq!(s.progress(end), 1.0);
    }

    #[test]
    fn tahoe_knob_is_inset_as_measured_and_travels_the_rest() {
        let b = Rectangle { x: 0.0, y: 0.0, width: TAHOE_SIZE.0, height: TAHOE_SIZE.1 };
        let off = tahoe_knob(b, TAHOE_KNOB, 0.0, false);
        let on = tahoe_knob(b, TAHOE_KNOB, 1.0, false);
        // LumeOS: 2 px inset around the 22x16 pill knob on a 38x20 track.
        let inset = (TAHOE_SIZE.1 - TAHOE_KNOB.1) / 2.0;
        assert_eq!((off.x, off.y), (inset, inset));
        assert_eq!(on.x + on.width, TAHOE_SIZE.0 - inset);
        assert!(off.width > off.height, "a horizontal capsule");
        // Pressed, it stretches toward its travel and still fits.
        let held = tahoe_knob(b, TAHOE_KNOB, 1.0, true);
        assert_eq!(held.x + held.width, on.x + on.width);
        assert_eq!(held.width, TAHOE_KNOB.0 + TAHOE_PRESS_STRETCH);
        // compact keeps Tahoe's size; mini scales it, whichever comes first.
        let s = switch(false, |_| (), pal(false)).tahoe().compact();
        assert_eq!((s.width, s.height), TAHOE_SIZE);
        let m = switch(false, |_| (), pal(false)).mini().tahoe();
        assert_eq!((m.width, m.height), TAHOE_MINI_SIZE);
    }

    #[test]
    fn tahoe_off_is_settings_grey() {
        let light = tahoe_off(&pal(false));
        let dark = tahoe_off(&pal(true));
        assert!(light.r < pal(false).card.bg.r);
        assert!(dark.r > pal(true).card.bg.r);
    }

    #[test]
    fn switch_non_animated_jumps_immediately() {
        let t0 = Instant::now();
        let mut s = SwitchState::new(false);
        s.animate_to(true, t0, false);
        assert!(s.started.is_none());
        assert_eq!(s.progress(t0), 1.0);
    }
}
