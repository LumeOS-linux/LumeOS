//! Shell sliders: Control Center slider row (`CcSlider.qml` / `popups.rs`) and
//! standalone Settings slider (`SettingsSlider.qml`).

use std::ops::RangeInclusive;
use std::rc::Rc;

use cosmic::iced::widget::slider;
use cosmic::iced::{Alignment, Background, Border, Color, Length, mouse};
use cosmic::widget::{self, container, mouse_area};
use cosmic::Element;

use crate::palette::Palette;
use crate::shell::card::CARD_PAD;
use crate::tokens::slider as t;

/// Track thickness in px (`Theme.qml`: `ccSliderTrackHeight`, shared by CC and Settings).
pub const TRACK_HEIGHT: f32 = t::TRACK_HEIGHT;
/// Control Center knob radius in px (`Theme.qml`: `ccSliderThumbW/H: 18`, `popups.rs`: 9.0).
pub const CC_KNOB_RADIUS: f32 = t::CC_KNOB_RADIUS;
/// Settings slider knob radius in px (`Theme.qml`: `settingsSliderThumbSize: 16`).
pub const SETTINGS_KNOB_RADIUS: f32 = t::SETTINGS_KNOB_RADIUS;

/// Slider style matching `CcSlider.qml` / `SettingsSlider.qml` with a given knob radius.
pub fn slider_class(palette: Palette, knob_radius: f32) -> cosmic::theme::iced::Slider {
    let accent = palette.accent;
    let track = palette.card.track;
    // Subtle dark hairline derived from `palette.card.shadow` (`popups.rs`: 0.18 alpha).
    let knob_edge = Color { a: t::KNOB_EDGE, ..palette.card.shadow };
    let style = move |_: &cosmic::Theme| slider::Style {
        rail: slider::Rail {
            backgrounds: (Background::Color(accent), Background::Color(track)),
            width: TRACK_HEIGHT,
            border: Border { radius: (TRACK_HEIGHT / 2.0).into(), ..Default::default() },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: knob_radius },
            background: Background::Color(Color::WHITE),
            // `Theme.qml`: `hairline: 0.5`.
            border_width: t::KNOB_EDGE_W,
            border_color: knob_edge,
        },
        breakpoint: slider::Breakpoint { color: Color::TRANSPARENT },
    };
    cosmic::theme::iced::Slider::Custom {
        active: Rc::new(style),
        hovered: Rc::new(style),
        dragging: Rc::new(style),
    }
}

/// Control Center slider row (`CcSlider.qml` / `popups.rs`): 4 px track, 18 px white knob, and end icons.
pub fn slider_row<'a, M: Clone + 'static>(
    value: f32,
    left_icon: impl Into<Element<'a, M>>,
    right_icon: impl Into<Element<'a, M>>,
    on_left: Option<M>,
    on_change: impl Fn(f32) -> M + 'a,
    on_release: Option<M>,
    palette: Palette,
) -> Element<'a, M> {
    let left: Element<'a, M> = match on_left {
        Some(m) => mouse_area(left_icon)
            .interaction(mouse::Interaction::Pointer)
            .on_press(m)
            .into(),
        None => left_icon.into(),
    };
    let mut s = tahoe::slider(0.0..=1.0, value.clamp(0.0, 1.0), on_change, palette).step(0.01_f32);
    if let Some(release) = on_release {
        s = s.on_release(release);
    }
    // `popups.rs` `slider_row`: 22 px icon slots, 8 px spacing, 24 px height, CARD_PAD inset.
    container(
        widget::row::with_children(vec![
            container(left).width(t::CC_ICON_SLOT).center_x(t::CC_ICON_SLOT).into(),
            container(s).width(Length::Fill).into(),
            container(right_icon).width(t::CC_ICON_SLOT).center_x(t::CC_ICON_SLOT).into(),
        ])
        .spacing(t::CC_SPACING)
        .align_y(Alignment::Center),
    )
    .padding([0, CARD_PAD as u16])
    .height(t::CC_ROW_H)
    .into()
}

/// Standalone Settings slider (`SettingsSlider.qml`): 4 px track, 16 px white knob, arbitrary range.
pub fn settings_slider<'a, M: Clone + 'static>(
    range: RangeInclusive<f32>,
    value: f32,
    step: f32,
    on_change: impl Fn(f32) -> M + 'a,
    on_release: Option<M>,
    palette: Palette,
) -> Element<'a, M> {
    let clamped = value.clamp(*range.start(), *range.end());
    let mut s = slider(range, clamped, on_change)
        // `SettingsSlider.qml`: `implicitHeight: Math.max(18, Theme.settingsSliderThumbSize)`.
        .height(t::SETTINGS_H)
        .width(Length::Fill)
        .class(slider_class(palette, SETTINGS_KNOB_RADIUS));
    if step > 0.0 {
        s = s.step(step);
    }
    if let Some(release) = on_release {
        s = s.on_release(release);
    }
    s.into()
}

/// macOS Tahoe's slider, measured on System Settings @2x (Sound's alert
/// volume, Displays' brightness): a 6 track with round ends, the accent flat
/// up to the knob, Settings' grey after it; a white horizontal capsule knob
/// of 20 × 16 with a soft shadow, kept inside the track; with steps, dots of
/// 2 at each step's knob centre, 7 under the track's centre.
pub mod tahoe {
    use std::ops::RangeInclusive;

    use cosmic::iced::advanced::layout::{self, Layout};
    use cosmic::iced::advanced::renderer::{self, Renderer as _};
    use cosmic::iced::advanced::widget::{Tree, Widget, tree};
    use cosmic::iced::advanced::{Clipboard, Shell, mouse};
    use cosmic::iced::{Background, Border, Color, Event, Length, Rectangle, Shadow, Size, touch};
    use cosmic::Element;

    use crate::palette::{self, Palette};

    use crate::shell::button::{plate, shadows};
    use crate::tokens::{self, Set, slider as t};
    // As built; what is drawn is `tokens::now()`'s.
    pub const KNOB: (f32, f32) = t::TAHOE_KNOB;
    /// The widget's height: the knob and its shadow.
    pub const HEIGHT: f32 = t::TAHOE_HEIGHT;
    /// On a popup of the popups' material (F70): a capsule this tall, concave,
    /// filled in white up to the value (the approved preview's `.trilho`),
    /// drawn across the middle of [`GLASS_TOUCH_H`].
    pub const GLASS_H: f32 = 12.0;
    /// The slider's height there, where it takes the pointer: twice the
    /// capsule's, so it is as easy to catch as when it was drawn this tall.
    pub const GLASS_TOUCH_H: f32 = 24.0;

    /// A Tahoe slider over `range` (drag or press anywhere on it).
    pub fn slider<'a, M: Clone + 'a>(
        range: RangeInclusive<f32>,
        value: f32,
        on_change: impl Fn(f32) -> M + 'a,
        palette: Palette,
    ) -> Slider<'a, M> {
        Slider {
            range,
            value,
            step: 0.0,
            ticks: false,
            on_change: Some(Box::new(on_change)),
            on_release: None,
            palette,
            #[cfg(feature = "a11y")]
            id: cosmic::widget::Id::unique(),
        }
    }

    #[allow(missing_debug_implementations)]
    pub struct Slider<'a, M> {
        range: RangeInclusive<f32>,
        value: f32,
        step: f32,
        ticks: bool,
        on_change: Option<Box<dyn Fn(f32) -> M + 'a>>,
        on_release: Option<M>,
        palette: Palette,
        /// what whoever reads the window knows it by.
        #[cfg(feature = "a11y")]
        id: cosmic::widget::Id,
    }

    impl<'a, M: Clone + 'a> Slider<'a, M> {
        /// Values snap to `step` (0: continuous).
        #[must_use]
        pub fn step(mut self, step: f32) -> Self {
            self.step = step.max(0.0);
            self
        }

        /// Dots under each step, as Sound's alert volume (needs a step).
        #[must_use]
        pub fn ticks(mut self) -> Self {
            self.ticks = true;
            self
        }

        /// Sent when the press or drag ends.
        #[must_use]
        pub fn on_release(mut self, m: M) -> Self {
            self.on_release = Some(m);
            self
        }

        #[must_use]
        pub fn disabled(mut self) -> Self {
            self.on_change = None;
            self
        }

        fn fraction(&self) -> f32 {
            let (a, b) = (*self.range.start(), *self.range.end());
            if b > a { ((self.value - a) / (b - a)).clamp(0.0, 1.0) } else { 0.0 }
        }

        /// The value under `x`: the knob's centre follows the cursor.
        fn value_at(&self, bounds: Rectangle, x: f32) -> f32 {
            let (a, b) = (*self.range.start(), *self.range.end());
            let w = self.knob_w();
            let t = ((x - bounds.x - w / 2.0) / (bounds.width - w).max(1.0)).clamp(0.0, 1.0);
            snap(a + t * (b - a), a, b, self.step)
        }

        /// On a popup of today's material (F70): a thick capsule, its white
        /// fill the knob. In `nevoa` a slider is the same everywhere.
        fn thick(&self) -> bool {
            self.palette.glass.is_some() && !self.palette.nevoa
        }

        fn knob_w(&self) -> f32 {
            if self.thick() { GLASS_H } else { tokens::now().slider.tahoe_knob.0 }
        }

        fn height(&self) -> f32 {
            if self.thick() { GLASS_TOUCH_H } else { tokens::now().slider.tahoe_height }
        }

        /// How many steps, when there are few enough to dot.
        fn tick_count(&self) -> usize {
            let span = self.range.end() - self.range.start();
            if !self.ticks || self.step <= 0.0 || span <= 0.0 {
                return 0;
            }
            let n = (span / self.step).round() as usize + 1;
            if n <= 32 { n } else { 0 }
        }
    }

    fn snap(v: f32, a: f32, b: f32, step: f32) -> f32 {
        let v = if step > 0.0 { a + ((v - a) / step).round() * step } else { v };
        v.clamp(a.min(b), a.max(b))
    }

    /// On the material: the track across the middle of `bounds` (the
    /// slider's, as tall as it takes the pointer) and its white fill up to a
    /// fraction `t`, whose end is the knob: [`GLASS_H`] tall, at least as wide.
    fn glass_rects(bounds: Rectangle, t: f32) -> (Rectangle, Rectangle) {
        let track = Rectangle { y: bounds.center_y() - GLASS_H / 2.0, height: GLASS_H, ..bounds };
        let end = track.x + GLASS_H + (track.width - GLASS_H).max(0.0) * t.clamp(0.0, 1.0);
        let filled = Rectangle { width: (end - track.x).max(GLASS_H).min(track.width), ..track };
        (track, filled)
    }

    /// Where the knob sits for a fraction `t` of the range.
    fn knob(bounds: Rectangle, (width, height): (f32, f32), t: f32) -> Rectangle {
        let x = bounds.x + (bounds.width - width).max(0.0) * t;
        Rectangle { x, y: bounds.center_y() - height / 2.0, width, height }
    }

    /// The colours of a slider that is not [`Slider::thick`].
    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Drawn {
        track: Color,
        filled: Color,
        tick: Color,
        /// Top and bottom.
        knob: [Color; 2],
        knob_edge: Color,
        knob_shadows: [Shadow; 2],
    }

    impl Drawn {
        /// The knob at `k`, from the bottom up. A border takes the place of the
        /// plate under it: `nevoa`'s faint line is a pixel around the whole
        /// knob, as drawn, and not the knob's own last one.
        fn knob_quads(&self, set: &Set, k: Rectangle) -> Vec<(renderer::Quad, Background)> {
            let t = &set.slider;
            let round = |by: f32| Border { radius: (t.tahoe_knob.1 / 2.0 + by).into(), ..Border::default() };
            let clear = Background::Color(Color::TRANSPARENT);
            let shade = |shadow: Shadow| (renderer::Quad { bounds: k, border: round(0.0), shadow, ..renderer::Quad::default() }, clear);
            let [far, near] = self.knob_shadows;
            let mut quads = Vec::with_capacity(4);
            if far.color.a > 0.0 {
                quads.push(shade(far));
            }
            if set.nevoa() {
                let by = t.tahoe_knob_edge_w;
                if near.color.a > 0.0 {
                    quads.push(shade(near));
                }
                let line = renderer::Quad { bounds: k.expand(by), border: round(by), ..renderer::Quad::default() };
                quads.push((line, Background::Color(self.knob_edge)));
                quads.push((renderer::Quad { bounds: k, border: round(0.0), ..renderer::Quad::default() }, plate(self.knob)));
            } else {
                let border = Border { width: t.tahoe_knob_edge_w, color: self.knob_edge, ..round(0.0) };
                quads.push((renderer::Quad { bounds: k, border, shadow: near, ..renderer::Quad::default() }, plate(self.knob)));
            }
            quads
        }

        fn new(set: &Set, p: &Palette, enabled: bool) -> Drawn {
            let (t, c) = (&set.slider, &p.control);
            let edge = Color { a: t.tahoe_knob_edge, ..Color::BLACK };
            // `nevoa`: filled in the ink, a round knob of a control's height.
            if set.nevoa() {
                let shown = |c: Color| if enabled { c } else { Color { a: c.a * set.control.dimmed, ..c } };
                return Drawn {
                    track: shown(c.fill_2),
                    filled: if enabled { p.fg } else { p.off(p.fg, set.control.dimmed) },
                    tick: shown(c.ink_3),
                    // Never seen through: the track goes under it.
                    knob: [c.knob_top, c.knob_base].map(|c| if enabled { c } else { p.off(c, set.control.dimmed) }),
                    knob_edge: shown(edge),
                    knob_shadows: if enabled { shadows(set, p) } else { [Shadow::default(); 2] },
                };
            }
            let dim = |c: Color| if enabled { c } else { palette::over(p.card.bg, c, t.tahoe_disabled) };
            let tick = if p.dark { Color::WHITE } else { Color::BLACK };
            Drawn {
                track: dim(super::super::switch::off_track(set, p)),
                filled: dim(p.accent),
                tick: dim(palette::over(p.card.bg, tick, t.tahoe_tick_ink.get(p.dark))),
                knob: if enabled { [c.knob_top, c.knob_base] } else { [palette::over(p.card.bg, Color::WHITE, t.tahoe_disabled_knob); 2] },
                knob_edge: edge,
                knob_shadows: [
                    Shadow::default(),
                    // Settings: 228 under the knob on a 246 card, 236 over it.
                    palette::shadow(
                        t.tahoe_knob_shadow_y,
                        t.tahoe_knob_shadow_blur,
                        Color { a: t.tahoe_knob_shadow.get(p.dark), ..Color::BLACK },
                    ),
                ],
            }
        }
    }

    #[derive(Default)]
    struct State {
        dragging: bool,
        /// The last value sent during this drag (the app may lag a frame).
        sent: Option<f32>,
    }

    impl<'a, M: Clone + 'a> Widget<M, cosmic::Theme, cosmic::Renderer> for Slider<'a, M> {
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<State>()
        }

        fn state(&self) -> tree::State {
            tree::State::new(State::default())
        }

        fn size(&self) -> Size<Length> {
            Size::new(Length::Fill, Length::Fixed(self.height()))
        }

        fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
            layout::Node::new(limits.resolve(Length::Fill, Length::Fixed(self.height()), Size::ZERO))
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
            let Some(on_change) = self.on_change.as_ref() else { return };
            let state = tree.state.downcast_mut::<State>();
            let bounds = layout.bounds();
            let this = &*self;
            let change = |x: f32, state: &mut State, shell: &mut Shell<'_, M>| {
                let v = this.value_at(bounds, x);
                if (v - state.sent.unwrap_or(this.value)).abs() > f32::EPSILON {
                    state.sent = Some(v);
                    shell.publish(on_change(v));
                }
            };
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                | Event::Touch(touch::Event::FingerPressed { .. }) => {
                    if let Some(p) = cursor.position_over(bounds) {
                        state.dragging = true;
                        state.sent = None;
                        change(p.x, state, shell);
                        shell.capture_event();
                    }
                }
                Event::Mouse(mouse::Event::CursorMoved { .. }) | Event::Touch(touch::Event::FingerMoved { .. }) => {
                    if state.dragging
                        && let Some(p) = cursor.position()
                    {
                        change(p.x, state, shell);
                        shell.capture_event();
                    }
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. }) => {
                    if state.dragging {
                        state.dragging = false;
                        state.sent = None;
                        if let Some(m) = self.on_release.clone() {
                            shell.publish(m);
                        }
                        shell.capture_event();
                    }
                }
                #[cfg(feature = "a11y")]
                Event::A11y(id, asked) if cosmic::iced_accessibility::IdEq::eq(&self.id, id) => {
                    use cosmic::iced_accessibility::accesskit::{Action, ActionData};
                    // As a press on the value and the end of it.
                    if let (Action::SetValue, Some(ActionData::NumericValue(to))) = (asked.action, &asked.data)
                        && to.is_finite()
                    {
                        let v = snap(*to as f32, *self.range.start(), *self.range.end(), self.step);
                        if (v - self.value).abs() > f32::EPSILON {
                            shell.publish(on_change(v));
                            if let Some(m) = self.on_release.clone() {
                                shell.publish(m);
                            }
                        }
                    }
                    shell.capture_event();
                }
                _ => {}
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
            use cosmic::iced_accessibility::accesskit::{Action, Node, Rect, Role};
            let b = layout.bounds();
            let mut node = Node::new(Role::Slider);
            node.set_bounds(Rect::new(f64::from(b.x), f64::from(b.y), f64::from(b.x + b.width), f64::from(b.y + b.height)));
            node.set_min_numeric_value(f64::from(*self.range.start()));
            node.set_max_numeric_value(f64::from(*self.range.end()));
            node.set_numeric_value(f64::from(self.value));
            if self.step > 0.0 {
                node.set_numeric_value_step(f64::from(self.step));
            }
            if self.on_change.is_some() {
                node.add_action(Action::SetValue);
            } else {
                node.set_disabled();
            }
            cosmic::iced_accessibility::A11yTree::leaf(node, self.id.clone())
        }

        /// lume: a click there is its own, but not when it is off.
        #[cfg(feature = "a11y")]
        fn a11y_covers(&self, layout: Layout<'_>, _: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
            use cosmic::iced_accessibility::{Cover, Over};
            let b = layout.bounds();
            let how = if self.on_change.is_some() { Cover::Taken } else { Cover::Drawn };
            out.push(Over::new(b.x, b.y, b.width, b.height, how));
        }

        fn mouse_interaction(
            &self,
            tree: &Tree,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            _viewport: &Rectangle,
            _renderer: &cosmic::Renderer,
        ) -> mouse::Interaction {
            let dragging = tree.state.downcast_ref::<State>().dragging;
            if self.on_change.is_some() && (dragging || cursor.is_over(layout.bounds())) {
                mouse::Interaction::Pointer
            } else {
                mouse::Interaction::default()
            }
        }

        fn draw(
            &self,
            _tree: &Tree,
            renderer: &mut cosmic::Renderer,
            _theme: &cosmic::Theme,
            style: &renderer::Style,
            layout: Layout<'_>,
            _cursor: mouse::Cursor,
            _viewport: &Rectangle,
        ) {
            let p = self.palette;
            let b = layout.bounds();
            let enabled = self.on_change.is_some();
            if let Some(g) = p.glass.filter(|_| self.thick()) {
                // The track, a little concave, and its white fill up to the
                // value, the fill's end the knob.
                let scale = style.scale_factor as f32;
                let dim = |mut r: crate::relief::Relief| {
                    if !enabled {
                        r.fill = r.fill.map(|c| Color { a: c.a * 0.5, ..c });
                    }
                    r
                };
                let (track, filled) = glass_rects(b, self.fraction());
                crate::relief::draw(renderer, track, GLASS_H / 2.0, &dim(g.track), scale);
                // The fill in a layer of its own, over all of the track: iced
                // draws a layer's quads before its images, and the track's
                // corners would land on the fill's (7m1 of R-F70). Room for
                // its shadows.
                let room = g.fill.shadows.iter().map(|s| s.offset.y.abs() + s.blur_radius).fold(1.0, f32::max);
                renderer.with_layer(filled.expand(room), |renderer| {
                    crate::relief::draw(renderer, filled, GLASS_H / 2.0, &dim(g.fill), scale);
                });
                return;
            }
            let set = tokens::now();
            let t = &set.slider;
            let d = Drawn::new(set, &p, enabled);
            let k = knob(b, t.tahoe_knob, self.fraction());
            let cy = b.center_y();
            let track = Rectangle { x: b.x, y: cy - t.tahoe_track_h / 2.0, width: b.width, height: t.tahoe_track_h };
            let round = Border { radius: (t.tahoe_track_h / 2.0).into(), ..Border::default() };
            renderer.fill_quad(renderer::Quad { bounds: track, border: round, ..renderer::Quad::default() }, Background::Color(d.track));
            let filled = Rectangle { width: (k.center_x() - b.x).max(t.tahoe_track_h), ..track };
            renderer.fill_quad(renderer::Quad { bounds: filled, border: round, ..renderer::Quad::default() }, Background::Color(d.filled));
            let n = self.tick_count();
            if n >= 2 {
                let size = t.tahoe_tick;
                for i in 0..n {
                    let x = knob(b, t.tahoe_knob, i as f32 / (n - 1) as f32).center_x();
                    let y = cy + t.tahoe_tick_drop;
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: Rectangle { x: x - size / 2.0, y: y - size / 2.0, width: size, height: size },
                            border: Border { radius: (size / 2.0).into(), ..Border::default() },
                            ..renderer::Quad::default()
                        },
                        Background::Color(d.tick),
                    );
                }
            }
            for (quad, fill) in d.knob_quads(set, k) {
                renderer.fill_quad(quad, fill);
            }
        }
    }

    impl<'a, M: Clone + 'a> From<Slider<'a, M>> for Element<'a, M> {
        fn from(s: Slider<'a, M>) -> Self {
            Element::new(s)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn pal() -> Palette {
            let set = lume_tokens::live::tried("[tokens]\nvisual = \"hoje\"\n").unwrap().set;
            Palette::of(&set, false, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false)
        }

        #[test]
        fn the_knob_stays_on_the_track_and_follows_the_cursor() {
            let b = Rectangle { x: 10.0, y: 0.0, width: 200.0, height: HEIGHT };
            assert_eq!(knob(b, KNOB, 0.0).x, 10.0);
            assert_eq!(knob(b, KNOB, 1.0).x + KNOB.0, 210.0);
            assert_eq!(knob(b, KNOB, 0.5).center_y(), b.center_y());
            let s = slider(0.0..=1.0, 0.0, |v| v, pal());
            // The knob's centre lands under the cursor.
            assert!((s.value_at(b, 10.0 + KNOB.0 / 2.0 + (200.0 - KNOB.0) * 0.5) - 0.5).abs() < 1e-6);
            assert_eq!(s.value_at(b, -50.0), 0.0);
            assert_eq!(s.value_at(b, 500.0), 1.0);
        }

        #[test]
        fn on_the_glass_it_is_a_thick_capsule_filled_to_the_cursor() {
            let mut p = pal().with_popup_material(Some(0.335)).popup_look(0.0);
            let s = slider(0.0..=1.0, 0.0, |v| v, p);
            assert!(s.thick());
            let b = Rectangle { x: 0.0, y: 0.0, width: 224.0, height: GLASS_TOUCH_H };
            assert!((s.value_at(b, GLASS_H / 2.0 + (224.0 - GLASS_H) / 2.0) - 0.5).abs() < 1e-6);
            p.glass = None;
            assert!(!slider(0.0..=1.0, 0.0, |v| v, p).thick());
        }

        #[test]
        fn on_the_glass_it_is_drawn_12_tall_and_caught_24_tall() {
            let p = pal().with_popup_material(Some(0.335)).popup_look(0.0);
            let s = slider(0.0..=1.0, 0.0, |v| v, p);
            assert_eq!((GLASS_H, GLASS_TOUCH_H), (12.0, 24.0));
            // It takes the pointer 24 tall...
            assert_eq!(s.height(), GLASS_TOUCH_H);
            assert_eq!(s.size().height, Length::Fixed(24.0));
            // ...and is drawn 12 tall across its middle.
            let b = Rectangle { x: 10.0, y: 40.0, width: 224.0, height: GLASS_TOUCH_H };
            for t in [0.0, 0.5, 1.0] {
                let (track, filled) = glass_rects(b, t);
                assert_eq!((track.x, track.y, track.width, track.height), (10.0, 46.0, 224.0, 12.0));
                assert_eq!((filled.x, filled.y, filled.height), (10.0, 46.0, 12.0));
                assert_eq!(track.center_y(), b.center_y());
                // The fill's end is the knob: its round end's centre is
                // where the value is, at the cursor.
                let knob = filled.x + filled.width - GLASS_H / 2.0;
                assert!((s.value_at(b, knob) - t).abs() < 1e-6, "{t}");
            }
            // At the ends, the knob is a whole capsule of 12, inside the track.
            assert_eq!(glass_rects(b, 0.0).1.width, GLASS_H);
            assert_eq!(glass_rects(b, 1.0).1.width, b.width);
            assert_eq!(s.value_at(b, b.x), 0.0);
            assert_eq!(s.value_at(b, b.x + b.width), 1.0);
            assert_eq!(s.value_at(b, b.x + GLASS_H / 2.0), 0.0);
            assert_eq!(s.value_at(b, b.x + b.width - GLASS_H / 2.0), 1.0);
            // Without the material, as before.
            let mut off = p;
            off.glass = None;
            assert_eq!(slider(0.0..=1.0, 0.0, |v| v, off).height(), HEIGHT);
        }

        fn set(visual: &str) -> Set {
            lume_tokens::live::tried(&format!("[tokens]\nvisual = \"{visual}\"\n")).unwrap().set
        }

        /// What it was drawn with before.
        #[test]
        fn today_it_is_drawn_as_before() {
            let set = set("hoje");
            for dark in [true, false] {
                let p = Palette::of(&set, dark, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false);
                let ink = if dark { Color::WHITE } else { Color::BLACK };
                let track = palette::over(p.card.bg, ink, if dark { 0.30 } else { 0.24 });
                let tick = palette::over(p.card.bg, ink, if dark { 0.30 } else { 0.28 });
                let d = Drawn::new(&set, &p, true);
                assert_eq!((d.track, d.filled, d.tick, d.knob), (track, p.accent, tick, [Color::WHITE; 2]));
                assert_eq!((d.knob_edge.a, d.knob_shadows[0].color.a), (0.06, 0.0));
                assert_eq!(d.knob_shadows[1].color.a, if dark { 0.35 } else { 0.20 });
                let off = Drawn::new(&set, &p, false);
                assert_eq!((off.track, off.filled), (palette::over(p.card.bg, track, 0.5), palette::over(p.card.bg, p.accent, 0.5)));
                assert_eq!(off.knob, [palette::over(p.card.bg, Color::WHITE, 0.7); 2]);
            }
        }

        #[test]
        fn in_nevoa_the_knob_is_whole_within_its_line() {
            let k = Rectangle { x: 20.0, y: 4.0, width: 16.0, height: 16.0 };
            for visual in ["hoje", "nevoa"] {
                let set = set(visual);
                let by = set.slider.tahoe_knob_edge_w;
                for (dark, enabled) in [(true, true), (true, false), (false, true), (false, false)] {
                    let p = Palette::of(&set, dark, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false);
                    let d = Drawn::new(&set, &p, enabled);
                    let quads = d.knob_quads(&set, k);
                    let (top, fill) = quads.last().unwrap();
                    assert_eq!((top.bounds, *fill), (k, plate(d.knob)));
                    if visual == "hoje" {
                        assert_eq!((top.border.width, top.border.color, top.shadow), (by, d.knob_edge, d.knob_shadows[1]));
                        continue;
                    }
                    assert_eq!(top.border.width, 0.0, "nothing takes the plate's place");
                    let (line, fill) = &quads[quads.len() - 2];
                    assert_eq!((line.bounds, line.border.width, *fill), (k.expand(by), 0.0, Background::Color(d.knob_edge)));
                }
            }
        }

        #[test]
        fn in_nevoa_how_much_is_filled_is_seen_at_3_and_it_all_fits() {
            let set = set("nevoa");
            let t = &set.slider;
            for (dark, ground) in [(true, Color::from_rgb8(0x1B, 0x1C, 0x20)), (false, Color::WHITE)] {
                let p = Palette::of(&set, dark, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false);
                let d = Drawn::new(&set, &p, true);
                let track = Color { a: 1.0, ..palette::over(ground, d.track, d.track.a) };
                assert!(palette::contrast(d.filled, track) >= 3.0, "dark {dark}");
            }
            assert!(t.tahoe_knob.1 <= t.tahoe_height && t.tahoe_track_h <= t.tahoe_knob.1);
            assert!(t.tahoe_tick_drop - t.tahoe_tick / 2.0 >= t.tahoe_knob.1 / 2.0, "a dot is not under the knob");
            assert!(t.tahoe_tick_drop + t.tahoe_tick / 2.0 <= t.tahoe_height / 2.0, "nor out of the widget");
        }

        /// As anywhere else, and what is filled is seen (3:1) over white behind
        /// a dark sheet and over black behind a light one.
        #[test]
        fn in_nevoa_it_is_the_same_on_the_glass() {
            let set = set("nevoa");
            for dark in [true, false] {
                let accent = Color::from_rgb8(0x32, 0x75, 0xF0);
                let solid = Palette::of(&set, dark, accent, 1.0, true).with_popup_material(Some(set.popup_glass.opacity));
                let p = solid.popup_look_of(&set, solid.popup_tone()).on_sheet();
                assert!(p.glass.is_some());
                let s = slider(0.0..=1.0, 0.0, |v| v, p);
                assert!(!s.thick());
                assert_eq!(s.height(), tokens::now().slider.tahoe_height);
                let d = Drawn::new(&set, &p, true);
                assert_eq!(d.filled, p.fg);
                for place in [p, p.on_card()] {
                    for track in place.under(&[d.track], false) {
                        let has = palette::contrast(d.filled, track);
                        assert!(has >= palette::SEEN, "dark {dark}, {:?}: {has:.2}", place.place);
                    }
                }
            }
        }

        #[test]
        fn steps_snap_and_dot() {
            let b = Rectangle { x: 0.0, y: 0.0, width: 100.0, height: HEIGHT };
            let s = slider(0.0..=10.0, 0.0, |v| v, pal()).step(2.0).ticks();
            assert_eq!(s.tick_count(), 6);
            assert_eq!(s.value_at(b, KNOB.0 / 2.0 + (100.0 - KNOB.0) * 0.38), 4.0);
            // No dots without a step, or past 32 of them.
            assert_eq!(slider(0.0..=1.0, 0.0, |v| v, pal()).ticks().tick_count(), 0);
            assert_eq!(slider(0.0..=100.0, 0.0, |v| v, pal()).step(1.0).ticks().tick_count(), 0);
            // Settings: dots at the knob's centre for each step.
            assert_eq!(knob(b, KNOB, 0.0).center_x(), KNOB.0 / 2.0);
        }
    }
}
