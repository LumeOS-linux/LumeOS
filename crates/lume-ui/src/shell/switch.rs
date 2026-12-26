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
    Background, Border, Color, Event, Length, Rectangle, Shadow, Size, touch, window,
};
use cosmic::Element;

use crate::anim;
use crate::palette::{self, Palette};

use super::button::plate;
use crate::tokens::{self, Set};

/// An animated switch. Its measures and colours are `[switch]`'s and the
/// palette's.
pub fn switch<'a, M: Clone + 'static>(
    value: bool,
    on_toggle: impl Fn(bool) -> M + 'a,
    palette: Palette,
) -> Switch<'a, M> {
    Switch { value, on_toggle: Some(Box::new(on_toggle)), palette, animated: true, mini: false, #[cfg(feature = "a11y")] id: cosmic::widget::Id::unique() }
}

/// Custom widget implementing `SettingsSwitch.qml` with on-demand frame redraws.
#[allow(missing_debug_implementations)]
pub struct Switch<'a, M> {
    value: bool,
    on_toggle: Option<Box<dyn Fn(bool) -> M + 'a>>,
    palette: Palette,
    animated: bool,
    mini: bool,
    /// what whoever reads the window knows it by.
    #[cfg(feature = "a11y")]
    id: cosmic::widget::Id,
}

impl<'a, M: Clone + 'static> Switch<'a, M> {
    /// In a popover: the same as anywhere else.
    #[must_use]
    pub fn compact(self) -> Self {
        self
    }

    /// The only one there is.
    #[must_use]
    pub fn tahoe(self) -> Self {
        self
    }

    /// A menu row's, smaller.
    #[must_use]
    pub fn mini(mut self) -> Self {
        self.mini = true;
        self
    }

    fn measures(&self) -> Measures {
        Measures::of(tokens::now(), self.mini)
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
        let (w, h) = self.measures().size;
        Size::new(Length::Fixed(w), Length::Fixed(h))
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &cosmic::Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        let (w, h) = self.measures().size;
        layout::Node::new(Size::new(w, h))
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
            #[cfg(feature = "a11y")]
            Event::A11y(id, asked) if cosmic::iced_accessibility::IdEq::eq(&self.id, id) => {
                if matches!(asked.action, cosmic::iced_accessibility::accesskit::Action::Click)
                    && let Some(on_toggle) = self.on_toggle.as_ref()
                {
                    let next = !self.value;
                    shell.publish(on_toggle(next));
                    state.animate_to(next, Instant::now(), self.animated);
                    shell.request_redraw();
                }
                shell.capture_event();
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

    #[cfg(feature = "a11y")]
    fn id(&self) -> Option<cosmic::widget::Id> {
        Some(self.id.clone())
    }

    #[cfg(feature = "a11y")]
    fn set_id(&mut self, id: cosmic::widget::Id) {
        self.id = id;
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, _: &Tree, _: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        use cosmic::iced_accessibility::accesskit::{Action, Node, Rect, Role, Toggled};
        let b = layout.bounds();
        let mut node = Node::new(Role::Switch);
        node.set_bounds(Rect::new(f64::from(b.x), f64::from(b.y), f64::from(b.x + b.width), f64::from(b.y + b.height)));
        node.set_toggled(Toggled::from(self.value));
        if self.on_toggle.is_some() {
            node.add_action(Action::Click);
        } else {
            node.set_disabled();
        }
        cosmic::iced_accessibility::A11yTree::leaf(node, self.id.clone())
    }

    /// lume: a click there is its own, also when it is off.
    #[cfg(feature = "a11y")]
    fn a11y_covers(
        &self,
        layout: Layout<'_>,
        _state: &Tree,
        out: &mut Vec<cosmic::iced_accessibility::Over>,
    ) {
        let b = layout.bounds();
        out.push(cosmic::iced_accessibility::Over::new(
            b.x,
            b.y,
            b.width,
            b.height,
            cosmic::iced_accessibility::Cover::Taken,
        ));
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
        let enabled = self.on_toggle.is_some();
        let hovered = enabled && (state.hovered || cursor.is_over(bounds));
        let set = tokens::now();
        let d = Drawn::new(set, &self.palette, state.progress(Instant::now()), enabled, hovered, state.pressed);
        let k = knob_at(bounds, self.measures(), d.progress, if state.pressed { set.switch.press_stretch } else { 0.0 });
        let (track, ring) = d.borders(set, bounds.height / 2.0);
        renderer.fill_quad(renderer::Quad { bounds, border: track, ..renderer::Quad::default() }, plate(d.track));
        if let Some(border) = ring {
            renderer.fill_quad(
                renderer::Quad { bounds, border, ..renderer::Quad::default() },
                Background::Color(Color::TRANSPARENT),
            );
        }
        renderer.fill_quad(
            renderer::Quad {
                bounds: k,
                border: Border { radius: (k.height / 2.0).into(), width: d.knob_edge_w, color: d.knob_edge },
                shadow: d.knob_shadow,
                ..renderer::Quad::default()
            },
            Background::Color(d.knob),
        );
    }
}

/// The track, and the knob on and off.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Measures {
    size: (f32, f32),
    on: (f32, f32),
    off: (f32, f32),
}

impl Measures {
    fn of(set: &Set, mini: bool) -> Measures {
        let t = &set.switch;
        if mini {
            Measures { size: t.mini_size, on: t.mini_knob, off: t.mini_knob_off }
        } else {
            Measures { size: t.size, on: t.knob, off: t.knob_off }
        }
    }
}

/// Where the knob is, `progress` of the way: at each end as far from the
/// side as from the top, growing from one size to the other on the way, and
/// `stretch` wider toward its travel.
fn knob_at(bounds: Rectangle, m: Measures, progress: f32, stretch: f32) -> Rectangle {
    let between = |a: f32, b: f32| a + (b - a) * progress;
    let (w, height) = (between(m.off.0, m.on.0), between(m.off.1, m.on.1));
    let width = w + stretch;
    let left = (bounds.height - m.off.1) / 2.0;
    let right = bounds.width - (bounds.height - m.on.1) / 2.0 - m.on.0 - stretch;
    Rectangle { x: bounds.x + between(left, right.max(left)), y: bounds.y + (bounds.height - height) / 2.0, width, height }
}

/// The colours of a switch `progress` of the way on.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawn {
    progress: f32,
    /// Top and bottom.
    track: [Color; 2],
    edge: Color,
    knob: Color,
    knob_edge: Color,
    knob_edge_w: f32,
    knob_shadow: Shadow,
}

impl Drawn {
    /// The track's border, and the ring laid over the track. A border takes
    /// the place of the plate under it, so that a faint one leaves a hollow
    /// all round and the track smaller: `nevoa`'s ring, which goes out as the
    /// switch goes on, is a quad of its own.
    fn borders(&self, set: &Set, radius: f32) -> (Border, Option<Border>) {
        let edge = Border { radius: radius.into(), width: set.switch.edge_w, color: self.edge };
        if set.nevoa() {
            (Border { width: 0.0, color: Color::TRANSPARENT, ..edge }, (self.edge.a > 0.0).then_some(edge))
        } else {
            (edge, None)
        }
    }

    fn new(set: &Set, p: &Palette, progress: f32, enabled: bool, hovered: bool, pressed: bool) -> Drawn {
        let t = &set.switch;
        let ink = |c: Color, a: f32| Color { a, ..c };
        // `nevoa`: a ring and a knob of the faint ink, that the accent fills.
        if set.nevoa() {
            let c = &p.control;
            let shown = |c: Color| if enabled { c } else { ink(c, c.a * set.control.dimmed) };
            let off = if hovered { palette::atop(c.fill, c.fill_2) } else { c.fill_2 };
            let on = if hovered { [c.accent_hover; 2] } else { [c.accent_top, p.accent] };
            return Drawn {
                progress,
                track: on.map(|on| shown(lerp_color(off, on, progress))),
                edge: shown(ink(c.ink_3, c.ink_3.a * (1.0 - progress))),
                knob: {
                    let knob = lerp_color(c.ink_3, c.on_accent, progress);
                    if enabled { knob } else { p.off(knob, set.control.dimmed) }
                },
                knob_edge: Color::TRANSPARENT,
                knob_edge_w: 0.0,
                knob_shadow: Shadow::default(),
            };
        }
        let mut track = lerp_color(off_track(set, p), p.accent, progress);
        if hovered {
            track = if p.dark || progress > 0.5 {
                palette::over(track, Color::WHITE, t.hover_lighten)
            } else {
                palette::over(track, Color::BLACK, t.hover_darken)
            };
        }
        if !enabled {
            track = palette::over(p.card.bg, track, t.disabled_track);
        }
        let lit = p.dark || progress > 0.5;
        Drawn {
            progress,
            track: [track; 2],
            edge: ink(if lit { Color::WHITE } else { Color::BLACK }, if progress > 0.5 { t.edge_on } else { t.edge_off.get(p.dark) }),
            knob: if !enabled {
                palette::over(p.card.bg, Color::WHITE, t.disabled_knob)
            } else {
                ink(Color::WHITE, if pressed { t.knob_pressed } else { 1.0 })
            },
            knob_edge: if pressed { ink(Color::WHITE, t.knob_pressed_edge) } else { ink(Color::BLACK, t.knob_edge) },
            knob_edge_w: t.edge_w,
            knob_shadow: palette::shadow(t.knob_shadow_y, t.knob_shadow_blur, ink(Color::BLACK, t.knob_shadow.get(p.dark))),
        }
    }
}

/// The off track, and a slider's empty part.
pub(crate) fn off_track(set: &Set, p: &Palette) -> Color {
    let ink = if p.dark { Color::WHITE } else { Color::BLACK };
    palette::over(p.card.bg, ink, set.switch.off.get(p.dark))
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

    fn pal(set: &Set, dark: bool) -> Palette {
        Palette::of(set, dark, Color::from_rgb8(0x33, 0x74, 0xEE), 1.0, false)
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

    fn set(visual: &str) -> Set {
        lume_tokens::live::tried(&format!("[tokens]\nvisual = \"{visual}\"\n")).unwrap().set
    }

    #[test]
    fn the_knob_is_as_far_from_the_side_as_from_the_top_at_both_ends() {
        for visual in ["hoje", "nevoa"] {
            for mini in [false, true] {
                let set = set(visual);
                let m = Measures::of(&set, mini);
                let b = Rectangle { x: 0.0, y: 0.0, width: m.size.0, height: m.size.1 };
                let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-3, "{visual} {mini}: {a} {b}");
                let (off, on) = (knob_at(b, m, 0.0, 0.0), knob_at(b, m, 1.0, 0.0));
                near(off.x, off.y);
                near(b.width - on.x - on.width, on.y);
                // Held, it stretches toward its travel and still fits.
                let held = knob_at(b, m, 1.0, set.switch.press_stretch);
                near(held.x + held.width, on.x + on.width);
                near(held.width, on.width + set.switch.press_stretch);
            }
        }
        // As approved: 5 in and 12 across, then 3 in and 16.
        let m = Measures::of(&set("nevoa"), false);
        let b = Rectangle { x: 0.0, y: 0.0, width: 38.0, height: 22.0 };
        assert_eq!((knob_at(b, m, 0.0, 0.0).x, knob_at(b, m, 1.0, 0.0).x), (5.0, 19.0));
    }

    /// What it was drawn with before its values went to `[switch]`.
    #[test]
    fn today_it_is_drawn_as_before() {
        let set = set("hoje");
        for dark in [false, true] {
            let p = pal(&set, dark);
            let d = |on: f32, enabled, hovered, pressed| Drawn::new(&set, &p, on, enabled, hovered, pressed);
            let off = palette::over(p.card.bg, if dark { Color::WHITE } else { Color::BLACK }, if dark { 0.30 } else { 0.24 });
            assert_eq!(d(0.0, true, false, false).track, [off; 2]);
            // On, it comes through the blend: as drawn, in 8 bits.
            let on = |d: Drawn, c: Color| assert_eq!(d.track.map(Color::into_rgba8), [c.into_rgba8(); 2]);
            on(d(1.0, true, false, false), p.accent);
            on(d(1.0, true, true, false), palette::over(p.accent, Color::WHITE, 0.06));
            assert_eq!(d(1.0, true, false, false).edge, Color::from_rgba(1.0, 1.0, 1.0, 0.18));
            let edge = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.09) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.08) };
            assert_eq!(d(0.0, true, false, false).edge, edge);
            assert_eq!(d(0.0, true, false, false).knob, Color::WHITE);
            assert_eq!(d(0.0, true, false, true).knob, Color::from_rgba(1.0, 1.0, 1.0, 0.72));
            assert_eq!(d(0.0, true, false, true).knob_edge, Color::from_rgba(1.0, 1.0, 1.0, 0.78));
            assert_eq!(d(0.0, false, false, false).knob, palette::over(p.card.bg, Color::WHITE, 0.7));
            let s = d(0.0, true, false, false).knob_shadow;
            assert_eq!((s.color.a, s.offset.y, s.blur_radius), (if dark { 0.34 } else { 0.22 }, 1.5, 4.5));
        }
    }

    /// Its state is told by more than the accent: the ring and the knob off,
    /// the fill and the knob on, each 3:1 on the page (#FFFFFF, #1B1C20).
    #[test]
    fn in_nevoa_on_and_off_are_seen_at_3() {
        let set = set("nevoa");
        for dark in [false, true] {
            let ground = if dark { Color::from_rgb8(0x1B, 0x1C, 0x20) } else { Color::WHITE };
            let accent = tokens::color(lume_tokens::Color::parse(if dark { "#ABB1FF" } else { "#4149BE" }).unwrap());
            let p = Palette::of(&set, dark, accent, 1.0, false);
            let on = |under: Color, c: Color| Color { a: 1.0, ..palette::over(under, c, c.a) };
            let off = Drawn::new(&set, &p, 0.0, true, false, false);
            let track = on(ground, off.track[0]);
            assert!(palette::contrast(on(track, off.edge), ground) >= 3.0);
            assert!(palette::contrast(on(track, off.knob), track) >= 3.0);
            let lit = Drawn::new(&set, &p, 1.0, true, false, false);
            assert_eq!(lit.edge.a, 0.0);
            for t in lit.track {
                assert!(palette::contrast(t, ground) >= 3.0 && palette::contrast(lit.knob, t) >= 3.0);
            }
        }
    }

    #[test]
    fn in_nevoa_the_track_is_whole_under_its_ring() {
        for visual in ["hoje", "nevoa"] {
            let set = set(visual);
            for (dark, on) in [(false, 0.0), (false, 0.5), (false, 1.0), (true, 0.0), (true, 0.5), (true, 1.0)] {
                let d = Drawn::new(&set, &pal(&set, dark), on, true, false, false);
                let (track, ring) = d.borders(&set, 11.0);
                if visual == "nevoa" {
                    assert_eq!(track.width, 0.0, "dark {dark}, {on} on: nothing takes the plate's place");
                    assert_eq!(ring.map(|r| (r.width, r.color)), (on < 1.0).then_some((set.switch.edge_w, d.edge)));
                } else {
                    assert_eq!((track.width, track.color, ring), (set.switch.edge_w, d.edge, None));
                }
            }
        }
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
