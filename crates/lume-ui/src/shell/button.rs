//! The button, one for every program: a label, an icon or both, at one of
//! four sizes, and in what it means ([`Kind`]). Its colours are the
//! palette's `control`, its measures `[control]`; no program gives it one.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::gradient::Linear;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Gradient, Length, Pixels, Radians, Shadow};
use cosmic::widget::{self, icon};
use lume_tokens::Set;

use crate::palette::{Palette, shadow};
use crate::relief::{Relief, relief};
use crate::text::{self, Style};
use crate::tokens;

/// What pressing it means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Neutral,
    /// The one a dialog is for: the accent.
    Primary,
    /// Of several, the one in use.
    Chosen,
    /// What it does cannot be undone: Quit, Discard, Delete, Clear All, Shut
    /// Down. Never over `danger_soft`: its edge would not be seen in the dark.
    Danger,
    /// Stops what is going on, or says something is wrong, and destroys
    /// nothing: a recording, a muted microphone, Try again.
    Stop,
    Good,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Size {
    Tiny,
    Small,
    /// A row's, a toolbar's.
    #[default]
    Normal,
    /// A dialog's.
    Large,
}

/// A size's measures: its height, the label's inset and size, the corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measures {
    pub height: f32,
    pub pad_x: f32,
    pub text: f32,
    pub radius: f32,
}

impl Size {
    pub fn measures(self, set: &Set) -> Measures {
        let t = &set.control;
        let (height, pad_x, text, radius) = match self {
            Size::Tiny => (t.height_tiny, t.pad_x_tiny, t.text_tiny, t.radius_tiny),
            Size::Small => (t.height_small, t.pad_x_small, t.text_small, t.radius_small),
            Size::Normal => (t.height, t.pad_x, t.text, t.radius),
            Size::Large => (t.height_large, t.pad_x_large, t.text_large, t.radius_large),
        };
        Measures { height, pad_x, text, radius }
    }
}

/// A plate from top to bottom at rest, under the pointer and pressed, what
/// is written on it, and whether it casts the controls' shadows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub rest: [Color; 2],
    pub hover: [Color; 2],
    pub pressed: [Color; 2],
    pub ink: Color,
    pub raised: bool,
}

impl Look {
    pub fn new(kind: Kind, p: &Palette) -> Look {
        let c = &p.control;
        // A soft plate takes the veil under the pointer; pressed it is back at
        // rest, as the raised ones: a second veil would cost its label 4.5:1.
        let soft = |plate: Color, ink: Color| Look {
            rest: [plate; 2],
            hover: [crate::palette::atop(c.fill, plate); 2],
            pressed: [plate; 2],
            ink,
            raised: false,
        };
        match kind {
            Kind::Neutral => {
                Look { rest: [c.top, c.base], hover: [c.hover; 2], pressed: [c.pressed; 2], ink: p.fg, raised: true }
            }
            Kind::Primary => Look {
                rest: [c.accent_top, p.accent],
                hover: [c.accent_hover; 2],
                pressed: [c.accent_pressed; 2],
                ink: c.on_accent,
                raised: true,
            },
            Kind::Chosen => soft(c.chosen, p.accent),
            Kind::Danger => Look {
                rest: [c.danger_solid; 2],
                hover: [c.danger_hover; 2],
                pressed: [c.danger_pressed; 2],
                ink: c.on_danger_solid,
                raised: true,
            },
            Kind::Stop => soft(c.danger_soft, p.danger),
            Kind::Good => soft(c.success_soft, p.success),
        }
    }
}

/// `[top, base]` as a background: a flat one stays a plain colour.
pub(crate) fn plate([top, base]: [Color; 2]) -> Background {
    if top == base {
        return Background::Color(top);
    }
    Background::Gradient(Gradient::Linear(Linear::new(Radians(std::f32::consts::PI)).add_stop(0.0, top).add_stop(1.0, base)))
}

/// The shadows of a raised control.
pub(crate) fn shadows(set: &Set, p: &Palette) -> [Shadow; 2] {
    let t = &set.control;
    [shadow(t.shadow_y, t.shadow_blur, p.control.shadow), shadow(t.contact_y, t.contact_blur, p.control.contact)]
}

/// A plate that is only its shadows, for what draws its own fill.
pub(crate) fn lifted(set: &Set, p: &Palette) -> Relief {
    Relief {
        fill: [Color::TRANSPARENT; 3],
        mid: 0.5,
        ring: Color::TRANSPARENT,
        top: Color::TRANSPARENT,
        bottom: Color::TRANSPARENT,
        wire: Color::TRANSPARENT,
        shadows: shadows(set, p),
        lens: None,
    }
}

/// A raised control's plate, from `top` to `base`, with its shadows.
pub(crate) fn raised(set: &Set, p: &Palette, [top, base]: [Color; 2]) -> Relief {
    Relief { fill: [top, crate::palette::mix(top, base, 0.5), base], ..lifted(set, p) }
}

/// A button that says `label`.
pub fn button<'a, M: Clone + 'static>(label: impl Into<Cow<'a, str>>, palette: Palette) -> Button<'a, M> {
    Button { label: Some(label.into()), icon: None, kind: Kind::Neutral, size: Size::Normal, width: Length::Shrink, on_press: None, palette }
}

/// A square one with an icon alone.
pub fn icon_button<'a, M: Clone + 'static>(icon: icon::Handle, palette: Palette) -> Button<'a, M> {
    Button { label: None, icon: Some(icon), kind: Kind::Neutral, size: Size::Normal, width: Length::Shrink, on_press: None, palette }
}

/// See [`button`]. Without a message to send it is off.
#[allow(missing_debug_implementations)]
pub struct Button<'a, M> {
    label: Option<Cow<'a, str>>,
    icon: Option<icon::Handle>,
    kind: Kind,
    size: Size,
    width: Length,
    on_press: Option<M>,
    palette: Palette,
}

impl<'a, M: Clone + 'static> Button<'a, M> {
    #[must_use]
    pub fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    #[must_use]
    pub fn size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }

    /// An icon before the label.
    #[must_use]
    pub fn icon(mut self, icon: icon::Handle) -> Self {
        self.icon = Some(icon);
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    #[must_use]
    pub fn on_press(mut self, message: M) -> Self {
        self.on_press = Some(message);
        self
    }

    #[must_use]
    pub fn on_press_maybe(mut self, message: Option<M>) -> Self {
        self.on_press = message;
        self
    }

    pub fn view(self) -> Element<'a, M> {
        let set = tokens::now();
        let (t, m, p) = (&set.control, self.size.measures(set), self.palette);
        let on = self.on_press.is_some();
        // Off, the plate, the label and the icon fade as one.
        let shown = move |c: Color| if on { c } else { Color { a: c.a * t.disabled, ..c } };
        let look = Look::new(self.kind, &p);
        let ink = shown(look.ink);
        let square = self.label.is_none();
        let mut content = widget::row::with_capacity(2).spacing(t.gap).align_y(Alignment::Center);
        if let Some(icon) = self.icon {
            content = content.push(widget::icon::icon(icon).size(text::px(t.icon).round() as u16));
        }
        if let Some(label) = self.label {
            let strong = matches!(self.kind, Kind::Primary) || self.size == Size::Large;
            content = content.push(
                text::styled(label, Style::Control, strong)
                    .size(Pixels(text::px(m.text)))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(ink)),
            );
        }
        let content = widget::container(content).center_y(m.height).padding([0.0, if square { 0.0 } else { m.pad_x }]);
        let content = if square { content.center_x(m.height) } else { content.center_x(self.width) };
        let style = move |plate_of: [Color; 2], focused: bool| {
            let mut s = widget::button::Style::new();
            s.background = Some(plate(plate_of.map(shown)));
            s.border_radius = m.radius.into();
            s.text_color = Some(ink);
            s.icon_color = Some(ink);
            if focused {
                // The border, unseen, is the gap before the ring.
                s.border_width = t.focus_gap;
                s.outline_width = t.focus_w;
                s.outline_color = p.accent;
            }
            s
        };
        let button = widget::button::custom(content)
            .padding(0)
            .width(if square { Length::Shrink } else { self.width })
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |focused, _| style(look.rest, focused)),
                disabled: Box::new(move |_| style(look.rest, false)),
                hovered: Box::new(move |focused, _| style(look.hover, focused)),
                pressed: Box::new(move |focused, _| style(look.pressed, focused)),
            })
            .on_press_maybe(self.on_press);
        if look.raised && on {
            relief(button, lifted(set, &p), m.radius).into()
        } else {
            button.into()
        }
    }
}

impl<'a, M: Clone + 'static> From<Button<'a, M>> for Element<'a, M> {
    fn from(b: Button<'a, M>) -> Self {
        b.view()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{contrast, over};
    use lume_tokens::live::tried;

    const KINDS: [Kind; 6] = [Kind::Neutral, Kind::Primary, Kind::Chosen, Kind::Danger, Kind::Stop, Kind::Good];

    fn set(visual: &str) -> Set {
        tried(&format!("[tokens]\nvisual = \"{visual}\"\n")).unwrap().set
    }

    fn accent(set: &Set, dark: bool) -> Color {
        match set.palette.accent.get(dark) {
            lume_tokens::Paint::Color { opaque, .. } => tokens::color(opaque),
            _ => unreachable!(),
        }
    }

    #[test]
    fn today_it_is_the_shell_s_plain_button_and_casts_nothing() {
        let set = set("hoje");
        for dark in [true, false] {
            let p = Palette::of(&set, dark, accent(&set, dark), 1.0, false);
            let l = Look::new(Kind::Neutral, &p);
            assert_eq!((l.rest, l.hover, l.pressed), ([p.button; 2], [p.button_hover; 2], [p.button_pressed; 2]));
            assert!(matches!(plate(l.rest), Background::Color(_)));
            assert_eq!(Look::new(Kind::Danger, &p), Look { ink: p.danger, ..l });
            assert!(shadows(&set, &p).iter().all(|s| s.color.a == 0.0));
        }
    }

    /// On the window's own ground (#F8F8F6, #1B1C20): the plates are drawn
    /// over it, so what is read is worked out with it.
    #[test]
    fn in_nevoa_every_label_reads_at_4_5_in_every_state() {
        let set = set("nevoa");
        for (dark, ground) in [(true, Color::from_rgb8(0x1B, 0x1C, 0x20)), (false, Color::from_rgb8(0xF8, 0xF8, 0xF6))] {
            let p = Palette::of(&set, dark, accent(&set, dark), 1.0, false);
            for kind in KINDS {
                let l = Look::new(kind, &p);
                for plate in [l.rest, l.hover, l.pressed].concat() {
                    let under = Color { a: 1.0, ..over(ground, plate, plate.a) };
                    let c = contrast(l.ink, under);
                    assert!(c >= 4.5, "{kind:?} dark {dark}: {c:.2}");
                }
            }
        }
    }

    #[test]
    fn the_approved_accent_has_the_approved_top_and_ink() {
        let set = set("nevoa");
        for (dark, top, on) in [(true, 0xB8BDFF, 0x14163A), (false, 0x5159C8, 0xFFFFFF)] {
            let p = Palette::of(&set, dark, accent(&set, dark), 1.0, false);
            let near = |c: Color, hex: u32| {
                [(c.r, 16), (c.g, 8), (c.b, 0)].iter().all(|(v, s)| (v * 255.0 - ((hex >> s) & 0xff) as f32).abs() <= 2.0)
            };
            assert!(near(p.control.accent_top, top), "{:?}", p.control.accent_top);
            assert!(near(p.control.on_accent, on), "{:?}", p.control.on_accent);
        }
        // A dark accent of the user's own, on the dark theme: not #14163A.
        let p = Palette::of(&set, true, Color::from_rgb8(0x00, 0x3A, 0x80), 1.0, false);
        assert!(contrast(p.control.on_accent, p.accent) >= 4.5);
    }

    #[test]
    fn its_sizes_are_the_tokens_and_a_label_fits_each() {
        for visual in ["hoje", "nevoa"] {
            let set = set(visual);
            for size in [Size::Tiny, Size::Small, Size::Normal, Size::Large] {
                let m = size.measures(&set);
                assert!(m.text * 1.3 < m.height && m.radius <= m.height / 2.0, "{visual} {size:?}: {m:?}");
            }
        }
        assert_eq!(Size::Normal.measures(&set("nevoa")).height, 30.0);
    }
}
