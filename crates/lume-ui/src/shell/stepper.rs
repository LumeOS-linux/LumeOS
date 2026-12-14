//! Numeric stepper (`SettingsStepper.qml`): bare value label with round − and + buttons.
//!
//! Steps snap to the `step` grid (`SettingsStepper.qml`: `step(dir)`). Unlike
//! the QML version, inline text editing and timer-driven press-and-hold repeat
//! are omitted so the widget stays stateless with zero timers.

use std::borrow::Cow;
use std::rc::Rc;

use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget::{self, container, svg};
use cosmic::Element;

use crate::palette::{self, Palette};
use crate::tokens::stepper as t;

/// Round stepper button diameter and control height in px (`SettingsStepper.qml`: `implicitHeight: 30`).
pub const BUTTON_SIZE: f32 = t::BUTTON_SIZE;

// `SettingsStepper.qml`: 10×2 px rounded bars so − and + share identical stroke weight.
const MINUS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10"><rect x="0" y="4" width="10" height="2" rx="1" fill="#2e3436"/></svg>"##;
const PLUS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10"><rect x="0" y="4" width="10" height="2" rx="1" fill="#2e3436"/><rect x="4" y="0" width="2" height="10" rx="1" fill="#2e3436"/></svg>"##;

/// Creates a numeric stepper (`SettingsStepper.qml`) with − and + buttons.
pub fn stepper<'a, M: Clone + 'static>(
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    on_change: impl Fn(f32) -> M + 'a,
    palette: Palette,
) -> Stepper<'a, M> {
    Stepper {
        value,
        min,
        max: max.max(min),
        step: if step > 0.0 { step } else { 1.0 },
        decimals: 0,
        suffix: None,
        special_text: None,
        enabled: true,
        on_change: Box::new(on_change),
        palette,
    }
}

/// Builder for a numeric stepper (`SettingsStepper.qml`).
#[allow(missing_debug_implementations)]
pub struct Stepper<'a, M> {
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    decimals: usize,
    suffix: Option<Cow<'a, str>>,
    special_text: Option<Cow<'a, str>>,
    enabled: bool,
    on_change: Box<dyn Fn(f32) -> M + 'a>,
    palette: Palette,
}

impl<'a, M: Clone + 'static> Stepper<'a, M> {
    /// Sets the number of decimal digits to quantize and format (default `0`).
    #[must_use]
    pub fn decimals(mut self, decimals: usize) -> Self {
        self.decimals = decimals.min(6);
        self
    }

    /// Sets the unit suffix printed after the number (e.g. `" px"`, `"%"`).
    #[must_use]
    pub fn suffix(mut self, suffix: impl Into<Cow<'a, str>>) -> Self {
        self.suffix = Some(suffix.into());
        self
    }

    /// Sets label text replacing the number when at or below `min` (e.g. `"Never"`).
    #[must_use]
    pub fn special_text(mut self, text: impl Into<Cow<'a, str>>) -> Self {
        self.special_text = Some(text.into());
        self
    }

    /// Enables or disables stepping (default `true`).
    #[must_use]
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Consumes the builder and returns the stepper as an [`Element`].
    pub fn view(self) -> Element<'a, M> {
        let p = self.palette;
        let cur = quantize(self.value.clamp(self.min, self.max), self.decimals);
        let min_q = quantize(self.min, self.decimals);
        let max_q = quantize(self.max, self.decimals);

        let dec_msg = if self.enabled && cur > min_q {
            let next = stepped(cur, self.min, self.max, self.step, self.decimals, -1);
            (next != cur).then(|| (self.on_change)(next))
        } else {
            None
        };
        let inc_msg = if self.enabled && cur < max_q {
            let next = stepped(cur, self.min, self.max, self.step, self.decimals, 1);
            (next != cur).then(|| (self.on_change)(next))
        } else {
            None
        };

        let label = format_value(
            cur,
            min_q,
            self.decimals,
            self.suffix.as_deref(),
            self.special_text.as_deref(),
        );
        let fg = if self.enabled { p.fg } else { palette::over(p.card.bg, p.fg, t::DISABLED_TEXT) };

        // LumeOS elevated squircle stepper (matches `docs/settings-lume.html` `.stepper`):
        // `[ − | value | + ]` on a light crisp 30 px squircle-radius plate with soft shadow.
        let value_view = container(
            crate::text::styled(label, crate::text::Style::Callout, true)
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(fg)),
        )
        .padding([0.0, 7.0])
        .width(Length::Shrink)
        .height(24.0)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

        let plate_bg = if p.dark {
            Color::from_rgb8(0x2F, 0x33, 0x3F)
        } else {
            Color::from_rgb8(0xFB, 0xFC, 0xFE)
        };
        let plate_edge = if p.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.13)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.12)
        };
        let sep_color = if p.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.09)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.09)
        };
        let shadow_color = if p.dark {
            Color::from_rgba(0.0, 0.0, 0.0, 0.20)
        } else {
            Color::from_rgba(0.039, 0.078, 0.149, 0.06)
        };
        let sep = || {
            container(widget::Space::new().width(1).height(14)).class(cosmic::style::Container::Custom(Box::new(
                move |_| container::Style { background: Some(Background::Color(sep_color)), ..Default::default() },
            )))
        };

        let inner = widget::row::with_children(vec![
            step_button(MINUS_SVG, dec_msg, p),
            sep().into(),
            container(value_view).width(Length::Shrink).align_x(Alignment::Center).into(),
            sep().into(),
            step_button(PLUS_SVG, inc_msg, p),
        ])
        .spacing(2.0)
        .align_y(Alignment::Center);

        container(inner)
            .height(30.0)
            .padding([2.0, 3.0])
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(plate_bg)),
                border: Border { radius: 11.0.into(), width: 1.0, color: plate_edge },
                shadow: cosmic::iced::Shadow {
                    color: shadow_color,
                    offset: cosmic::iced::Vector::new(0.0, 1.0),
                    blur_radius: 4.0,
                },
                ..Default::default()
            })))
            .into()
    }
}

impl<'a, M: Clone + 'static> From<Stepper<'a, M>> for Element<'a, M> {
    fn from(s: Stepper<'a, M>) -> Self {
        s.view()
    }
}

fn step_button<'a, M: Clone + 'static>(
    glyph: &'static [u8],
    on_press: Option<M>,
    p: Palette,
) -> Element<'a, M> {
    let hover = if p.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.10) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.08) };
    let pressed = if p.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.16) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.13) };
    let enabled = on_press.is_some();
    let ink = if enabled { p.fg } else { Color { a: 0.30, ..p.fg } };

    let make_style = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = 8.0.into();
        s.icon_color = Some(ink);
        s.text_color = Some(ink);
        s
    };

    let icon = svg(svg::Handle::from_memory(glyph))
        .width(9.0)
        .height(9.0)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(ink) })));

    widget::button::custom(container(icon).center_x(Length::Fill).center_y(Length::Fill))
        .width(24.0)
        .height(24.0)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| make_style(None)),
            disabled: Box::new(move |_| make_style(None)),
            hovered: Box::new(move |_, _| make_style(Some(hover))),
            pressed: Box::new(move |_, _| make_style(Some(pressed))),
        })
        .on_press_maybe(on_press)
        .into()
}

fn quantize(v: f32, decimals: usize) -> f32 {
    let factor = 10_f64.powi(decimals as i32);
    ((f64::from(v) * factor).round() / factor) as f32
}

/// Snaps one step in `dir` (-1 or +1) onto the `step` grid (`SettingsStepper.qml`: `step(dir)`).
fn stepped(value: f32, min: f32, max: f32, step: f32, decimals: usize, dir: i8) -> f32 {
    let base = f64::from(quantize(value, decimals));
    let s = f64::from(step);
    let next = if dir > 0 {
        (base / s + 1e-9).floor() * s + s
    } else {
        (base / s - 1e-9).ceil() * s - s
    };
    quantize((next as f32).clamp(min, max), decimals)
}

fn format_value(
    value: f32,
    min: f32,
    decimals: usize,
    suffix: Option<&str>,
    special_text: Option<&str>,
) -> String {
    if let Some(special) = special_text
        && !special.is_empty()
        && value <= min
    {
        return special.to_string();
    }
    let num = if decimals > 0 {
        format!("{value:.decimals$}")
    } else {
        format!("{}", value.round() as i64)
    };
    match suffix {
        Some(suf) if !suf.is_empty() => format!("{num}{suf}"),
        _ => num,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_snap_matches_qml() {
        // `SettingsStepper.qml` comment: "7 + 5 -> 10, not 12".
        assert_eq!(stepped(7.0, 0.0, 100.0, 5.0, 0, 1), 10.0);
        assert_eq!(stepped(7.0, 0.0, 100.0, 5.0, 0, -1), 5.0);
        assert_eq!(stepped(10.0, 0.0, 100.0, 5.0, 0, 1), 15.0);
        assert_eq!(stepped(100.0, 0.0, 100.0, 5.0, 0, 1), 100.0);
        assert_eq!(stepped(0.0, 0.0, 100.0, 5.0, 0, -1), 0.0);
    }

    #[test]
    fn formatting_handles_decimals_suffix_and_special_text() {
        assert_eq!(format_value(0.0, 0.0, 0, Some(" min"), Some("Never")), "Never");
        assert_eq!(format_value(15.0, 0.0, 0, Some(" min"), Some("Never")), "15 min");
        assert_eq!(format_value(1.25, 0.0, 2, Some("x"), None), "1.25x");
    }
}
