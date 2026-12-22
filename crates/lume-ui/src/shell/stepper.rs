//! Numeric stepper: the value between its − and + on one plate (`[stepper]`).
//!
//! Steps snap to the `step` grid (`SettingsStepper.qml`: `step(dir)`). Unlike
//! the QML version, inline text editing and timer-driven press-and-hold repeat
//! are omitted so the widget stays stateless with zero timers.

use std::borrow::Cow;
use std::rc::Rc;

use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Pixels};
use cosmic::widget::{self, container, svg};
use cosmic::Element;

use crate::palette::{self, Palette};
use crate::relief::relief;
use crate::shell::button;
use crate::text::{self, Style};
use crate::tokens::{self, Set, color};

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
        let set = tokens::now();
        let t = &set.stepper;
        let nevoa = set.nevoa();
        // In `nevoa` what is off fades whole, as any other control.
        let fg = match (self.enabled, nevoa) {
            (true, _) => p.fg,
            (false, false) => palette::over(p.card.bg, p.fg, t.off_text),
            (false, true) => Color { a: p.fg.a * set.control.dimmed, ..p.fg },
        };

        let value = text::styled(label, Style::Callout, true)
            .size(Pixels(text::px(t.text)))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg));
        // At least as wide as the token says: an unseen strut under it.
        let value = widget::column::with_children(vec![
            widget::Space::new().width(t.value_min_w).height(0).into(),
            container(value).center_y(t.button).into(),
        ])
        .align_x(Alignment::Center);
        let value = container(value).padding([0.0, t.value_pad_x]);

        let mut parts: Vec<Element<'a, M>> =
            vec![step_button(MINUS_SVG, dec_msg, p, set), value.into(), step_button(PLUS_SVG, inc_msg, p, set)];
        if !nevoa {
            for at in [2, 1] {
                let line = color(t.divider.get(p.dark));
                parts.insert(at, container(widget::Space::new().width(1).height(t.divider_h)).class(filled(line)).into());
            }
        }
        let inner = widget::row::with_children(parts).spacing(t.gap).align_y(Alignment::Center);
        let plate = container(inner).height(t.height).padding(t.pad).align_y(Alignment::Center);
        if nevoa {
            let shown = |c: Color| if self.enabled { c } else { Color { a: c.a * set.control.dimmed, ..c } };
            let mut raised = button::raised(set, &p, [p.control.top, p.control.base].map(shown));
            if !self.enabled {
                raised.shadows = Default::default();
            }
            return relief(plate, raised, t.radius).into();
        }
        let (fill, edge) = (color(t.plate.get(p.dark)), color(t.edge.get(p.dark)));
        let shadow = palette::shadow(t.shadow_y, t.shadow_blur, color(t.shadow.get(p.dark)));
        plate
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(fill)),
                border: Border { radius: t.radius.into(), width: t.edge_w, color: edge },
                shadow,
                ..Default::default()
            })))
            .into()
    }
}

fn filled(c: Color) -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(move |_| container::Style { background: Some(Background::Color(c)), ..Default::default() }))
}

impl<'a, M: Clone + 'static> From<Stepper<'a, M>> for Element<'a, M> {
    fn from(s: Stepper<'a, M>) -> Self {
        s.view()
    }
}

fn step_button<'a, M: Clone + 'static>(glyph: &'static [u8], on_press: Option<M>, p: Palette, set: &'static Set) -> Element<'a, M> {
    let t = &set.stepper;
    let (hover, pressed) = if set.nevoa() {
        (p.control.fill, p.control.fill_2)
    } else {
        (color(t.hover.get(p.dark)), color(t.pressed.get(p.dark)))
    };
    let ink = if on_press.is_some() { p.fg } else { Color { a: t.off, ..p.fg } };

    let make_style = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = t.button_radius.into();
        s.icon_color = Some(ink);
        s.text_color = Some(ink);
        s
    };

    let icon = svg(svg::Handle::from_memory(glyph))
        .width(t.sign)
        .height(t.sign)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(ink) })));

    widget::button::custom(container(icon).center_x(Length::Fill).center_y(Length::Fill))
        .width(t.button)
        .height(t.button)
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
