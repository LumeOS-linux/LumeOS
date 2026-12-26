//! Visual HSV color picker modal for LumeOS Settings (`Appearance` accent
//! and `Window Decorations` border colors), matching `ColorField.qml`.

use std::f32::consts::{FRAC_PI_2, PI};

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::gradient::Linear;
use cosmic::iced::widget::canvas::{self, Action, Canvas, Geometry, Path, Stroke};
use cosmic::iced::widget::{Stack, mouse_area};
use cosmic::iced::{Alignment, Background, Border, Color, Event, Length, Point, Radians, Rectangle, Shadow, Vector, mouse};
use cosmic::widget;

use crate::look::{Look, mix, parse_hex};
use crate::widgets::{self, RADIUS_CTL, plain, text};

const SV_W: f32 = 256.0;
const SV_H: f32 = 160.0;
const HUE_H: f32 = 14.0;
const HUE_HIT_H: f32 = 24.0;

const PRESETS: [&str; 8] = [
    "#0A84FF", "#E91E63", "#FF453A", "#FF9F0A",
    "#30D158", "#14B8A6", "#BF5AF2", "#636B78",
];

#[derive(Debug, Clone)]
pub enum PickerMsg {
    Sv(f32, f32),
    Hue(f32),
    HexInput(String),
    Preset(&'static str),
    Apply,
    Cancel,
    Noop,
}

#[derive(Debug, Clone)]
pub struct PickerState {
    pub title: &'static str,
    pub hue: f32, // 0..=360
    pub sat: f32, // 0..=1
    pub val: f32, // 0..=1
    pub hex_input: String,
}

impl PickerState {
    pub fn from_hex(title: &'static str, hex: &str, fallback: Color) -> Self {
        let c = parse_hex(hex).unwrap_or(fallback);
        let (h, s, v) = rgb_to_hsv(c);
        let formatted = color_to_hex(c);
        Self { title, hue: h, sat: s, val: v, hex_input: formatted }
    }

    pub fn color(&self) -> Color {
        hsv_to_rgb(self.hue, self.sat, self.val)
    }

    pub fn hex(&self) -> String {
        color_to_hex(self.color())
    }

    /// Updates state from a picker interaction. Returns `Some(Some(hex))` on Apply,
    /// `Some(None)` on Cancel, and `None` while still open.
    pub fn update(&mut self, msg: PickerMsg) -> Option<Option<String>> {
        match msg {
            PickerMsg::Sv(s, v) => {
                self.sat = s.clamp(0.0, 1.0);
                self.val = v.clamp(0.0, 1.0);
                self.hex_input = self.hex();
                None
            }
            PickerMsg::Hue(h) => {
                self.hue = h.clamp(0.0, 360.0);
                self.hex_input = self.hex();
                None
            }
            PickerMsg::HexInput(s) => {
                self.hex_input = s.clone();
                let trimmed = s.trim();
                let normalized = if trimmed.starts_with('#') { trimmed.to_string() } else { format!("#{trimmed}") };
                if normalized.len() == 7
                    && let Some(c) = parse_hex(&normalized)
                {
                    let (h, sat, val) = rgb_to_hsv(c);
                    self.hue = h;
                    self.sat = sat;
                    self.val = val;
                }
                None
            }
            PickerMsg::Preset(hex) => {
                if let Some(c) = parse_hex(hex) {
                    let (h, s, v) = rgb_to_hsv(c);
                    self.hue = h;
                    self.sat = s;
                    self.val = v;
                    self.hex_input = hex.to_string();
                }
                None
            }
            PickerMsg::Apply => Some(Some(self.hex())),
            PickerMsg::Cancel => Some(None),
            PickerMsg::Noop => None,
        }
    }

    pub fn view<'a, M: Clone + 'static>(
        &'a self,
        look: &Look,
        map: impl Fn(PickerMsg) -> M + Copy + 'static,
    ) -> Element<'a, M> {
        let dark = look.dark;
        let live = self.color();
        let pure_hue = hsv_to_rgb(self.hue, 1.0, 1.0);

        // 1. 2D Saturation × Value gradient area (GPU linear gradients + interactive canvas cursor)
        let sv_base = widget::container(widget::Space::new())
            .width(SV_W)
            .height(SV_H)
            .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(pure_hue)),
                border: Border { radius: 9.0.into(), ..Default::default() },
                ..Default::default()
            })));

        let sv_white = widget::container(widget::Space::new())
            .width(SV_W)
            .height(SV_H)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                let g = Linear::new(Radians(FRAC_PI_2))
                    .add_stop(0.0, Color::WHITE)
                    .add_stop(1.0, Color::from_rgba(1.0, 1.0, 1.0, 0.0));
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Gradient(g.into())),
                    border: Border { radius: 9.0.into(), ..Default::default() },
                    ..Default::default()
                }
            })));

        let sv_black = widget::container(widget::Space::new())
            .width(SV_W)
            .height(SV_H)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                let g = Linear::new(Radians(PI))
                    .add_stop(0.0, Color::from_rgba(0.0, 0.0, 0.0, 0.0))
                    .add_stop(1.0, Color::BLACK);
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Gradient(g.into())),
                    border: Border {
                        radius: 9.0.into(),
                        width: 1.0,
                        color: if dark {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.14)
                        } else {
                            Color::from_rgba(0.0, 0.0, 0.0, 0.12)
                        },
                    },
                    ..Default::default()
                }
            })));

        let sv_canvas: Element<'a, M> = Canvas::new(SvCanvas { sat: self.sat, val: self.val, live, map })
            .width(SV_W)
            .height(SV_H)
            .into();

        let sv_box = Stack::new()
            .push(sv_base)
            .push(sv_white)
            .push(sv_black)
            .push(sv_canvas)
            .width(SV_W)
            .height(SV_H);

        // 2. Hue rainbow spectrum bar
        let hue_bar = widget::container(
            widget::container(widget::Space::new())
                .width(SV_W)
                .height(HUE_H)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    let g = Linear::new(Radians(FRAC_PI_2))
                        .add_stop(0.000, Color::from_rgb8(0xFF, 0x00, 0x00))
                        .add_stop(0.167, Color::from_rgb8(0xFF, 0xFF, 0x00))
                        .add_stop(0.333, Color::from_rgb8(0x00, 0xFF, 0x00))
                        .add_stop(0.500, Color::from_rgb8(0x00, 0xFF, 0xFF))
                        .add_stop(0.667, Color::from_rgb8(0x00, 0x00, 0xFF))
                        .add_stop(0.833, Color::from_rgb8(0xFF, 0x00, 0xFF))
                        .add_stop(1.000, Color::from_rgb8(0xFF, 0x00, 0x00));
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Gradient(g.into())),
                        border: Border {
                            radius: (HUE_H / 2.0).into(),
                            width: 1.0,
                            color: if dark {
                                Color::from_rgba(1.0, 1.0, 1.0, 0.14)
                            } else {
                                Color::from_rgba(0.0, 0.0, 0.0, 0.10)
                            },
                        },
                        ..Default::default()
                    }
                }))),
        )
        .width(SV_W)
        .height(HUE_HIT_H)
        .align_y(Alignment::Center);

        let hue_canvas: Element<'a, M> = Canvas::new(HueCanvas { hue: self.hue, pure_hue, map })
            .width(SV_W)
            .height(HUE_HIT_H)
            .into();

        let hue_box = Stack::new().push(hue_bar).push(hue_canvas).width(SV_W).height(HUE_HIT_H);

        // 3. Live preview chip + Hex text field
        let preview_chip = plain(
            widget::Space::new(),
            live,
            Border {
                radius: 8.0.into(),
                width: 1.0,
                color: if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.20) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.14) },
            },
        )
        .width(34)
        .height(28);

        let hex_input = widgets::text_field(
            widget::text_input("#RRGGBB", self.hex_input.as_str())
                .on_input(move |s| map(PickerMsg::HexInput(s)))
                .on_submit(move |_| map(PickerMsg::Apply))
                .width(Length::Fill),
            13.0,
            widgets::FieldEdge::Filled,
            look,
        );

        let hex_row = widget::row::with_children(vec![preview_chip.into(), hex_input.into()])
            .spacing(10)
            .align_y(Alignment::Center)
            .width(SV_W);

        // 4. Quick preset swatches, round.
        let side = 20.0_f32;
        let round = side / 2.0;
        let presets: Vec<Element<'a, M>> = PRESETS
            .iter()
            .map(|&hex| {
                let c = parse_hex(hex).unwrap_or(look.accent);
                let active = self.hex().eq_ignore_ascii_case(hex);
                let dot = plain(
                    widget::Space::new(),
                    c,
                    Border {
                        radius: round.into(),
                        width: if active { 2.0 } else { 1.0 },
                        color: if active {
                            Color::WHITE
                        } else if dark {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.16)
                        } else {
                            Color::from_rgba(0.0, 0.0, 0.0, 0.12)
                        },
                    },
                )
                .width(side)
                .height(side);
                let dot = mouse_area(dot).interaction(mouse::Interaction::Pointer).on_press(map(PickerMsg::Preset(hex)));
                lume_ui::told::chosen(active, lume_ui::told::called(hex, dot))
            })
            .collect();
        // In the new look the chosen one has the ring all that is chosen has.
        let presets = if widgets::nevoa() {
            let dot = |hex: &'static str| {
                let c = parse_hex(hex).unwrap_or(look.accent);
                let line = Border { radius: round.into(), width: 1.0, color: look.palette.control.line };
                let active = self.hex().eq_ignore_ascii_case(hex);
                let dot = widgets::chosen(plain(widget::Space::new(), c, line).width(side).height(side), active, round, look);
                let dot = mouse_area(dot).interaction(mouse::Interaction::Pointer).on_press(map(PickerMsg::Preset(hex)));
                lume_ui::told::chosen(active, lume_ui::told::called(hex, dot))
            };
            PRESETS.into_iter().map(dot).collect()
        } else {
            presets
        };
        let preset_row = widget::row::with_children(presets)
            .spacing(10)
            .align_y(Alignment::Center);

        if widgets::nevoa() {
            use lume_ui::shell::button::Kind;
            let body = widget::column::with_children(vec![
                sv_box.into(),
                hue_box.into(),
                hex_row.into(),
                widget::container(preset_row).center_x(SV_W).into(),
            ])
            .spacing(12)
            .align_x(Alignment::Center)
            .width(Length::Fill);
            let ask = lume_ui::shell::dialog::dialog(self.title, look.palette)
                .width(SV_W + 2.0 * lume_ui::tokens::now().dialog.pad)
                .body(body)
                .action(widgets::sheet_button("Cancel", Kind::Neutral, Some(map(PickerMsg::Cancel)), look))
                .action(widgets::sheet_button("Apply", Kind::Primary, Some(map(PickerMsg::Apply)), look));
            return widgets::sheet(ask, Some(map(PickerMsg::Cancel)), 1.0, look);
        }

        // 5. Cancel / Apply buttons (Apply tinted with live color!)
        let cancel_btn = widget::button::custom(
            widget::container(text::<M>("Cancel", 13.0, look.fg, Weight::Medium))
                .center_x(Length::Fill)
                .center_y(32),
        )
        .width(Length::Fill)
        .padding(0)
        .class(widgets::button_class(look, RADIUS_CTL))
        .on_press(map(PickerMsg::Cancel));

        let lum = 0.2126 * live.r + 0.7152 * live.g + 0.0722 * live.b;
        let apply_fg = if lum > 0.62 { Color::from_rgb8(0x14, 0x17, 0x1F) } else { Color::WHITE };
        let hover_live = mix(Color::WHITE, live, 0.08);
        let press_live = mix(Color::BLACK, live, 0.12);
        let live_style = move |bg: Color| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(bg));
            s.border_radius = RADIUS_CTL.into();
            s.text_color = Some(apply_fg);
            s
        };
        let apply_btn = widget::button::custom(
            widget::container(text::<M>("Apply", 13.0, apply_fg, Weight::Semibold))
                .center_x(Length::Fill)
                .center_y(32),
        )
        .width(Length::Fill)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| live_style(live)),
            disabled: Box::new(move |_| live_style(live)),
            hovered: Box::new(move |_, _| live_style(hover_live)),
            pressed: Box::new(move |_, _| live_style(press_live)),
        })
        .on_press(map(PickerMsg::Apply));

        let buttons = widget::row::with_children(vec![cancel_btn.into(), apply_btn.into()])
            .spacing(10)
            .width(SV_W);

        let body = widget::column::with_children(vec![
            text::<M>(self.title, 14.5, look.fg, Weight::Semibold).into(),
            sv_box.into(),
            hue_box.into(),
            hex_row.into(),
            widget::container(preset_row).center_x(SV_W).into(),
            widget::Space::new().height(2).into(),
            buttons.into(),
        ])
        .spacing(11)
        .align_x(Alignment::Center);

        let card_bg = if dark { Color::from_rgb8(0x1D, 0x20, 0x28) } else { Color::WHITE };
        let card_edge = if dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.16)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.12)
        };
        let card_shadow = Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.54 } else { 0.22 });

        let card = widget::container(body)
            .padding([16, 18])
            .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(card_bg)),
                border: Border { radius: 16.0.into(), width: 1.0, color: card_edge },
                shadow: Shadow { color: card_shadow, offset: Vector::new(0.0, 14.0), blur_radius: 36.0 },
                ..Default::default()
            })));

        // Intercept clicks inside the card so they don't hit the backdrop scrim.
        let card_shield = mouse_area(card).on_press(map(PickerMsg::Noop));

        let scrim_bg = Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.42 } else { 0.22 });
        let scrim = mouse_area(
            widget::container(widget::Space::new())
                .width(Length::Fill)
                .height(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(scrim_bg)),
                    ..Default::default()
                }))),
        )
        .on_press(map(PickerMsg::Cancel));

        Stack::new()
            .push(scrim)
            .push(
                widget::container(card_shield)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .center(Length::Fill),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

/// A picker knob's state: held or not, and its drawing, kept until it moves.
struct Knob<K> {
    dragging: bool,
    drawn: crate::demo::Drawn<K>,
}

impl<K> Default for Knob<K> {
    fn default() -> Self {
        Self { dragging: false, drawn: crate::demo::Drawn::default() }
    }
}

struct SvCanvas<F> {
    sat: f32,
    val: f32,
    live: Color,
    map: F,
}

impl<M, F> canvas::Program<M, cosmic::Theme, cosmic::Renderer> for SvCanvas<F>
where
    F: Fn(PickerMsg) -> M + Copy,
{
    type State = Knob<(f32, f32, Color)>;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<M>> {
        let pick = |p: Point| {
            let s = ((p.x - bounds.x) / bounds.width.max(1.0)).clamp(0.0, 1.0);
            let v = (1.0 - (p.y - bounds.y) / bounds.height.max(1.0)).clamp(0.0, 1.0);
            (self.map)(PickerMsg::Sv(s, v))
        };
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(p) = cursor.position_over(bounds) {
                    state.dragging = true;
                    return Some(Action::publish(pick(p)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.dragging => {
                if let Some(p) = cursor.position() {
                    return Some(Action::publish(pick(p)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.dragging => {
                state.dragging = false;
                return Some(Action::capture());
            }
            _ => {}
        }
        None
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        vec![state.drawn.draw(renderer, bounds.size(), (self.sat, self.val, self.live), |frame| {
            let cx = (self.sat * bounds.width).clamp(7.0, bounds.width - 7.0);
            let cy = ((1.0 - self.val) * bounds.height).clamp(7.0, bounds.height - 7.0);
            let center = Point::new(cx, cy);

            // Soft dark halo for visibility on white corners
            frame.stroke(
                &Path::circle(center, 8.0),
                Stroke::default().with_color(Color::from_rgba(0.0, 0.0, 0.0, 0.35)).with_width(1.5),
            );
            // Live color center
            frame.fill(&Path::circle(center, 6.0), self.live);
            // Crisp white ring
            frame.stroke(
                &Path::circle(center, 6.8),
                Stroke::default().with_color(Color::WHITE).with_width(2.2),
            );
        })]
    }

    fn mouse_interaction(&self, state: &Self::State, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if state.dragging || cursor.is_over(bounds) {
            mouse::Interaction::Crosshair
        } else {
            mouse::Interaction::default()
        }
    }
}

struct HueCanvas<F> {
    hue: f32,
    pure_hue: Color,
    map: F,
}

impl<M, F> canvas::Program<M, cosmic::Theme, cosmic::Renderer> for HueCanvas<F>
where
    F: Fn(PickerMsg) -> M + Copy,
{
    type State = Knob<(f32, Color)>;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<M>> {
        let pick = |p: Point| {
            let h = ((p.x - bounds.x) / bounds.width.max(1.0)).clamp(0.0, 1.0) * 360.0;
            (self.map)(PickerMsg::Hue(h))
        };
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(p) = cursor.position_over(bounds) {
                    state.dragging = true;
                    return Some(Action::publish(pick(p)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.dragging => {
                if let Some(p) = cursor.position() {
                    return Some(Action::publish(pick(p)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.dragging => {
                state.dragging = false;
                return Some(Action::capture());
            }
            _ => {}
        }
        None
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        vec![state.drawn.draw(renderer, bounds.size(), (self.hue, self.pure_hue), |frame| {
            let cx = ((self.hue / 360.0) * bounds.width).clamp(9.0, bounds.width - 9.0);
            let cy = bounds.height / 2.0;
            let center = Point::new(cx, cy);

            // In the new look a line around it, and no shadow under it.
            let under = if widgets::nevoa() { center } else { Point::new(cx, cy + 1.0) };
            frame.fill(&Path::circle(under, 9.2), Color::from_rgba(0.0, 0.0, 0.0, 0.28));
            frame.fill(&Path::circle(center, 8.8), Color::WHITE);
            frame.fill(&Path::circle(center, 5.4), self.pure_hue);
        })]
    }

    fn mouse_interaction(&self, state: &Self::State, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if state.dragging || cursor.is_over(bounds) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

pub fn rgb_to_hsv(c: Color) -> (f32, f32, f32) {
    let mx = c.r.max(c.g).max(c.b);
    let mn = c.r.min(c.g).min(c.b);
    let d = mx - mn;
    let h = if d < 1e-6 {
        0.0
    } else if (mx - c.r).abs() < 1e-6 {
        60.0 * (((c.g - c.b) / d).rem_euclid(6.0))
    } else if (mx - c.g).abs() < 1e-6 {
        60.0 * ((c.b - c.r) / d + 2.0)
    } else {
        60.0 * ((c.r - c.g) / d + 4.0)
    };
    let s = if mx < 1e-6 { 0.0 } else { d / mx };
    (h, s, mx)
}

pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> Color {
    let h = h.rem_euclid(360.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    Color::from_rgb(r + m, g + m, b + m)
}

pub fn color_to_hex(c: Color) -> String {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02X}{g:02X}{b:02X}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_hsv_round_trip() {
        for hex in ["#E91E63", "#0A84FF", "#30D158", "#FFFFFF", "#000000", "#FF9F0A"] {
            let st = PickerState::from_hex("Test", hex, Color::WHITE);
            assert_eq!(st.hex(), hex);
        }
    }
}
