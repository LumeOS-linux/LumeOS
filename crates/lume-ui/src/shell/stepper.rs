//! Numeric stepper: the value between its − and + on one plate (`[stepper]`).
//!
//! Steps snap to the `step` grid (`SettingsStepper.qml`: `step(dir)`). Unlike
//! the QML version, inline text editing and timer-driven press-and-hold repeat
//! are omitted so the widget stays stateless with zero timers.

use std::borrow::Cow;
use std::rc::Rc;

use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Pixels, Shadow};
use cosmic::widget::{self, container, svg};
use cosmic::Element;

use crate::palette::{self, Palette};
use crate::relief::{Relief, relief};
use crate::shell::fit::at_least;
use crate::shell::{button, focus};
use crate::text::{self, Style};
use crate::tokens::{self, Set, color};

// `SettingsStepper.qml`: 10×2 px rounded bars so − and + share identical stroke weight.
const MINUS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10"><rect x="0" y="4" width="10" height="2" rx="1" fill="#2e3436"/></svg>"##;
const PLUS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10"><rect x="0" y="4" width="10" height="2" rx="1" fill="#2e3436"/><rect x="4" y="0" width="2" height="10" rx="1" fill="#2e3436"/></svg>"##;

/// `nevoa`'s, as drawn: lines of 1 px and round ends at a sign of 12.
/// Their colour is given where they are drawn.
const MINUS_THIN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><rect x="5" y="11" width="14" height="2" rx="1"/></svg>"##;
const PLUS_THIN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><rect x="5" y="11" width="14" height="2" rx="1"/><rect x="11" y="5" width="2" height="14" rx="1"/></svg>"##;

/// The colours of the control.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    plate: [Color; 2],
    edge: Color,
    divider: Color,
    shadows: [Shadow; 2],
    ink: Color,
    /// A button's plate under the pointer and pressed, its sign, and the
    /// sign of one that is off.
    hover: Color,
    pressed: Color,
    sign: Color,
    sign_off: Color,
}

impl Look {
    fn new(set: &Set, p: &Palette, enabled: bool) -> Look {
        let (t, c) = (&set.stepper, &p.control);
        let sign_off = Color { a: t.off, ..p.fg };
        if set.nevoa() {
            // What is off fades whole, as any other control.
            let share = set.control.dimmed;
            let plate = [c.top, c.base];
            let ink = if enabled { p.fg } else { p.off(p.fg, share) };
            return Look {
                plate: if enabled { plate } else { plate.map(|c| Color { a: c.a * share, ..c }) },
                edge: Color::TRANSPARENT,
                divider: Color::TRANSPARENT,
                shadows: if enabled { button::shadows(set, p) } else { Default::default() },
                ink,
                hover: c.fill,
                pressed: c.fill_2,
                sign: ink,
                sign_off: if enabled { sign_off } else { ink },
            };
        }
        Look {
            plate: [color(t.plate.get(p.dark)); 2],
            edge: color(t.edge.get(p.dark)),
            divider: color(t.divider.get(p.dark)),
            shadows: [palette::shadow(t.shadow_y, t.shadow_blur, color(t.shadow.get(p.dark))), Shadow::default()],
            ink: if enabled { p.fg } else { palette::over(p.card.bg, p.fg, t.off_text) },
            hover: color(t.hover.get(p.dark)),
            pressed: color(t.pressed.get(p.dark)),
            sign: p.fg,
            sign_off,
        }
    }
}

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
        let look = Look::new(set, &p, self.enabled);
        let value = text::text(label, Style::Callout)
            .font(value_font(set))
            .size(Pixels(text::px(t.text)))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(look.ink));
        let value = container(at_least(t.value_min_w, value)).center_y(t.button).padding([0.0, t.value_pad_x]);

        let (minus, plus) = if nevoa { (MINUS_THIN_SVG, PLUS_THIN_SVG) } else { (MINUS_SVG, PLUS_SVG) };
        let mut parts: Vec<Element<'a, M>> =
            vec![step_button(minus, "Decrease", dec_msg, look, p, set), value.into(), step_button(plus, "Increase", inc_msg, look, p, set)];
        if !nevoa {
            for at in [2, 1] {
                parts.insert(at, container(widget::Space::new().width(1).height(t.divider_h)).class(filled(look.divider)).into());
            }
        }
        let inner = widget::row::with_children(parts).spacing(t.gap).align_y(Alignment::Center);
        let plate = container(inner).height(t.height).padding(t.pad).align_y(Alignment::Center);
        if nevoa {
            let raised = Relief { shadows: look.shadows, ..button::raised(set, &p, look.plate) };
            return relief(plate, raised, t.radius).into();
        }
        plate
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(look.plate[0])),
                border: Border { radius: t.radius.into(), width: t.edge_w, color: look.edge },
                shadow: look.shadows[0],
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

/// The value's face: its figures as wide as each other in `nevoa`, so that it
/// does not move as it counts.
fn value_font(set: &Set) -> cosmic::iced::Font {
    if set.nevoa() { text::tabular(Style::Readout.font()) } else { Style::Callout.font_emphasized() }
}

fn step_button<'a, M: Clone + 'static>(
    glyph: &'static [u8],
    name: &'static str,
    on_press: Option<M>,
    look: Look,
    p: Palette,
    set: &'static Set,
) -> Element<'a, M> {
    let t = &set.stepper;
    let ink = if on_press.is_some() { look.sign } else { look.sign_off };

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

    let button = widget::button::custom(container(icon).center_x(Length::Fill).center_y(Length::Fill))
        .width(t.button)
        .height(t.button)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| make_style(None)),
            disabled: Box::new(move |_| make_style(None)),
            hovered: Box::new(move |_, _| make_style(Some(look.hover))),
            pressed: Box::new(move |_, _| make_style(Some(look.pressed))),
        })
        .on_press_maybe(on_press);
    focus::ring(focus::called(button, name.into()), t.button_radius, &p).inside().into()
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

    fn hex(c: Color) -> String {
        let [r, g, b, a] = c.into_rgba8();
        format!("{r:02X}{g:02X}{b:02X}/{:.2}", f32::from(a) / 255.0)
    }

    /// The values are written here by hand: what it was drawn with before
    /// they went to `[stepper]`, and the approved drawing's.
    #[test]
    fn it_looks_as_it_did_and_as_the_drawing() {
        for (visual, dark, want) in [
            ("hoje", true, ["2F333F/1.00", "2F333F/1.00", "FFFFFF/0.13", "FFFFFF/0.09", "F5F7FC/1.00", "FFFFFF/0.10", "FFFFFF/0.16", "F5F7FC/0.30"]),
            ("hoje", false, ["FBFCFE/1.00", "FBFCFE/1.00", "0F172A/0.12", "0F172A/0.09", "1D1D1F/1.00", "0F172A/0.08", "0F172A/0.13", "1D1D1F/0.30"]),
            ("nevoa", true, ["FFFFFF/0.08", "FFFFFF/0.08", "000000/0.00", "000000/0.00", "F4F4F2/1.00", "FFFFFF/0.08", "FFFFFF/0.13", "F4F4F2/0.35"]),
            ("nevoa", false, ["14161E/0.06", "14161E/0.06", "000000/0.00", "000000/0.00", "1A1B1E/1.00", "14161E/0.06", "14161E/0.11", "1A1B1E/0.35"]),
        ] {
            let set = lume_tokens::live::tried(&format!("[tokens]\nvisual = \"{visual}\"\n")).unwrap().set;
            let p = Palette::of(&set, dark, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false);
            let l = Look::new(&set, &p, true);
            let got = [l.plate[0], l.plate[1], l.edge, l.divider, l.ink, l.hover, l.pressed, l.sign_off].map(hex);
            assert_eq!(got, want, "{visual} dark {dark}");
            let off = Look::new(&set, &p, false);
            if visual == "hoje" {
                assert_eq!(off.ink, palette::over(p.card.bg, p.fg, 0.4));
                assert_eq!(off.plate, l.plate);
                let s = l.shadows[0];
                assert_eq!((hex(s.color), s.offset.y, s.blur_radius), (if dark { "000000/0.20" } else { "0A1426/0.06" }.into(), 1.0, 4.0));
            } else {
                assert!(off.plate[0].a < l.plate[0].a && off.sign_off == off.ink && off.shadows[0].color.a == 0.0);
            }
        }
    }

    /// As approved: 30 + 52 + 30, the 52 with its insets.
    #[test]
    fn in_nevoa_it_is_112_wide_with_figures_of_one_width() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        let t = &set.stepper;
        assert_eq!(2.0 * (t.button + t.gap + t.pad[1]) + t.value_min_w + 2.0 * t.value_pad_x, 112.0);
        let font = value_font(&set);
        assert_eq!((font, font.weight), (text::tabular(font), cosmic::iced::font::Weight::Medium));
    }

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
