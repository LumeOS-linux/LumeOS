//! How the selector's pieces look. The one place of it that knows there are
//! two looks ([`Skin::of`]): what draws only asks. Today's goes away with
//! `hoje`. Everything here is solid: the screen under it is a frozen picture,
//! that lume-comp blurs nothing of.

use cosmic::Element;
use cosmic::iced::border::Radius;
use cosmic::iced::core::text::Wrapping;
use cosmic::iced::{Background, Border, Color, Length, Shadow, Vector};
use cosmic::widget::{self, container, text};
use lume_ui::shell::button;
use lume_ui::palette::Place;
use lume_ui::shell::sheet::sheet;
use lume_ui::text::{Style, Text};
use lume_ui::{palette, tokens};

use super::kit;
use crate::Look;

/// What a text says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Say {
    /// A name, a button's label.
    Label,
    /// A button's label while it is the one in use, a selection's size.
    Strong,
    /// Beside a name: a size, a scale.
    Quiet,
    /// The pointer's place, under the loupe.
    Place,
    Key,
}

/// What the pointer is doing with a button, or that it is the one in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Touch {
    Rest,
    Over,
    Held,
}

/// An opaque plate, with its line and its shadow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Plate {
    pub fill: Color,
    pub line: Color,
    pub line_w: f32,
    pub radius: f32,
    pub shadow: Shadow,
}

impl Plate {
    fn flat(fill: Color, radius: f32) -> Plate {
        Plate { fill, line: Color::TRANSPARENT, line_w: 0.0, radius, shadow: Shadow::default() }
    }

    pub fn border(&self) -> Border {
        Border { radius: self.radius.into(), width: self.line_w, color: self.line }
    }

    pub fn class<'a>(self) -> cosmic::style::Container<'a> {
        cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: (self.fill.a > 0.0).then_some(Background::Color(self.fill)),
            border: self.border(),
            shadow: self.shadow,
            ..Default::default()
        }))
    }
}

/// What goes over the frozen screen, at full opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Ink {
    pub accent: Color,
    /// Outside what is captured.
    pub dim: Color,
    /// Around the accent's line.
    pub halo: Color,
    pub handle: Color,
    pub handle_line: Color,
    /// How wide that line is, and how far out of the handle.
    pub handle_line_w: f32,
    pub handle_out: f32,
}

#[derive(Clone, Copy)]
pub(super) struct Skin {
    look: Look,
    drawn: bool,
}

fn at(a: f32, c: Color) -> Color {
    Color { a, ..c }
}

/// GNOME's --popover-bg-color, not the theme's plate (#26262b), so the
/// toolbar, the chips and the selected segment over them read as the QML's.
const TODAY_DARK: Color = Color::from_rgb(0x2e as f32 / 255.0, 0x2e as f32 / 255.0, 0x33 as f32 / 255.0);

impl Skin {
    pub fn of(look: &Look) -> Skin {
        let drawn = kit::nevoa();
        // Nothing here is on glass.
        Skin { look: if drawn { Look { place: Place::Solid, glass: None, ..*look } } else { *look }, drawn }
    }

    fn solid(&self) -> Color {
        match (self.drawn, self.look.dark) {
            (true, _) => self.look.sheet.solid,
            (_, true) => TODAY_DARK,
            _ => Color::WHITE,
        }
    }

    /// Today's `Theme.overlay(a)`.
    fn veil(&self, a: f32) -> Color {
        if self.look.dark { at(a, self.look.fg_on_accent) } else { at(a * 0.75, Color::BLACK) }
    }

    /// `s`, in the letters of what it says and in `ink`.
    pub fn say<'a>(&self, s: impl Into<std::borrow::Cow<'a, str>> + 'a, what: Say, ink: Color) -> Text<'a> {
        let t = if self.drawn {
            let (style, strong) = match what {
                Say::Label => (Style::Body, false),
                Say::Strong => (Style::Body, true),
                Say::Quiet => (Style::Callout, false),
                Say::Place => (Style::Subheadline, true),
                Say::Key => (Style::Compact, true),
            };
            let font = if strong { style.font_emphasized() } else { style.font() };
            let figures = matches!(what, Say::Quiet | Say::Place) || what == Say::Strong;
            lume_ui::text::styled(s, style, strong).font(if figures { lume_ui::text::tabular(font) } else { font })
        } else {
            let size = match what {
                Say::Label | Say::Strong => Style::Body,
                Say::Quiet => Style::Callout,
                Say::Place => Style::Subheadline,
                Say::Key => Style::Footnote,
            };
            // The same sizes, with the font's own line.
            let t = text(s).size(size.size());
            if matches!(what, Say::Label | Say::Quiet) { t } else { t.font(cosmic::font::semibold()) }
        };
        t.wrapping(Wrapping::None).class(cosmic::style::Text::Color(ink))
    }

    /// Today's plate of the toolbar and of the chips.
    fn plate(&self, radius: f32) -> Plate {
        let p = &self.look;
        let fill = self.solid();
        let ink = if p.dark { p.fg_on_accent } else { Color::BLACK };
        let shadow = Shadow { color: at(p.card.shadow.a * 0.4, p.card.shadow), offset: Vector::new(0.0, 2.0), blur_radius: 10.0 };
        Plate { fill, line: palette::over(fill, ink, 0.16), line_w: 1.0, radius, shadow }
    }

    /// The toolbar's card, under what is on it: as wide as it is given.
    pub fn bar<'a, M: 'a>(&self, high: f32) -> Element<'a, M> {
        let room = widget::Space::new().width(Length::Fill).height(high);
        if self.drawn {
            return sheet(self.look, |_| room).width(Length::Fill).menu().view();
        }
        container(room).class(self.plate(tokens::RADIUS_GROUP).class()).into()
    }

    /// The names and the sizes that float beside a selection.
    pub fn chip<'a, M: 'a>(&self, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
        if self.drawn {
            return sheet(self.look, |_| content).corners(tokens::now().control.radius).view();
        }
        container(content).class(self.plate(tokens::RADIUS_CTL).class()).into()
    }

    /// The pointer's place, under the loupe, `high`.
    pub fn place(&self, high: f32) -> Plate {
        let p = &self.look;
        if self.drawn {
            return Plate { line: p.control.line, line_w: 1.0, ..Plate::flat(self.solid(), tokens::now().control.radius.min(high / 2.0)) };
        }
        Plate { line: self.veil(0.14), line_w: 1.0, ..Plate::flat(at(0.92, p.card.bg), high / 2.0) }
    }

    pub fn divider(&self) -> Color {
        if self.drawn { self.look.control.line } else { self.veil(0.14) }
    }

    /// A button of the toolbar: `on`, the action in use; `primary`, the one
    /// that takes the capture. With the ink on it.
    pub fn button(&self, on: bool, primary: bool, touch: Touch, high: f32) -> (Plate, Color) {
        let p = &self.look;
        if on && primary {
            return self.take(touch, if self.drawn { tokens::now().control.radius } else { tokens::RADIUS_CTL });
        }
        if self.drawn {
            let (c, chosen) = (&p.control, self.chosen());
            let fill = match (on, touch) {
                (true, Touch::Rest) => chosen.rest[0],
                (true, Touch::Over) => chosen.hover[0],
                (true, Touch::Held) => chosen.pressed[0],
                (_, Touch::Rest) => Color::TRANSPARENT,
                (_, Touch::Over) => c.hover,
                (_, Touch::Held) => c.pressed,
            };
            return (Plate::flat(fill, high / 2.0), if on { chosen.ink } else { p.fg });
        }
        let fill = match (on, touch) {
            // Selected: a quiet grey, not the accent.
            (true, _) | (_, Touch::Held) => self.veil(0.17),
            (_, Touch::Over) => self.veil(0.09),
            _ => Color::TRANSPARENT,
        };
        (Plate::flat(fill, tokens::RADIUS_CTL), p.fg)
    }

    /// The shell's button of the one in use.
    fn chosen(&self) -> button::Look {
        button::Look::new(button::Kind::Chosen, &self.look)
    }

    /// The sign on a button whose word is in `ink`: of the action in use, the
    /// accent.
    pub fn sign(&self, on: bool, primary: bool, ink: Color) -> Color {
        if self.drawn && on && !primary { self.chosen().icon } else { ink }
    }

    fn take(&self, touch: Touch, radius: f32) -> (Plate, Color) {
        let p = &self.look;
        if self.drawn {
            let c = &p.control;
            let fill = match touch {
                Touch::Rest => p.accent,
                Touch::Over => c.accent_hover,
                Touch::Held => c.accent_pressed,
            };
            return (Plate::flat(fill, radius), c.on_accent);
        }
        let fill = match touch {
            Touch::Rest => p.accent,
            Touch::Over => palette::over(p.accent, Color::WHITE, 0.08),
            Touch::Held => palette::over(p.accent, Color::BLACK, 0.16),
        };
        (Plate::flat(fill, radius), p.fg_on_accent)
    }

    /// The same, in the chip of a selection's size.
    pub fn take_small(&self, held: bool) -> (Plate, Color) {
        self.take(if held { Touch::Held } else { Touch::Rest }, if self.drawn { tokens::now().control.radius_tiny } else { 5.0 })
    }

    /// A key's cap on a button, its ink and the inset at its sides.
    pub fn key(&self, on_accent: bool) -> (Plate, Color, u16) {
        let p = &self.look;
        if self.drawn {
            // The accent under it is not to show through what is read on it.
            let fill = if on_accent { p.sheet.solid } else { p.control.top };
            return (Plate::flat(fill, tokens::now().key.radius), p.fg, 5);
        }
        let (line, ink) = if on_accent { (at(0.32, p.fg_on_accent), at(0.72, p.fg_on_accent)) } else { (self.veil(0.32), p.fg_subtle) };
        (Plate { line, line_w: 0.5, ..Plate::flat(Color::TRANSPARENT, 4.0) }, ink, 4)
    }

    /// The guide beside the pointer, `high`: its fill, its ink, its corners.
    pub fn guide(&self, high: f32) -> (Color, Color, Radius) {
        let p = &self.look;
        let round = high / 2.0;
        if self.drawn {
            return (p.accent, p.control.on_accent, round.into());
        }
        (p.accent, p.fg_on_accent, Radius { top_left: 6.0, top_right: round, bottom_right: round, bottom_left: round })
    }

    /// Around the pixel in the middle of the loupe: inside, and outside it.
    pub fn aim(&self) -> [Color; 2] {
        if self.drawn { [self.solid(), self.look.fg] } else { [Color::WHITE, Color::TRANSPARENT] }
    }

    pub fn ink(&self) -> Ink {
        let p = &self.look;
        if self.drawn {
            return Ink {
                accent: p.accent,
                dim: p.sheet.scrim_capture,
                halo: at(0.55, self.solid()),
                handle: p.accent,
                handle_line: p.control.on_accent,
                handle_line_w: 2.0,
                handle_out: 2.0,
            };
        }
        Ink {
            accent: p.accent,
            dim: Color::from_rgba(0.02, 0.02, 0.02, 0.52),
            halo: at(0.55, Color::BLACK),
            handle: Color::WHITE,
            handle_line: Color::from_rgb8(0x11, 0x11, 0x14),
            handle_line_w: 1.0,
            handle_out: 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_ui::palette::contrast;

    fn skins(drawn: bool) -> [Skin; 2] {
        [true, false].map(|dark| Skin { look: Look::new(dark, Color::from_rgb8(0x3B, 0x82, 0xF6), 1.0), drawn })
    }

    #[test]
    fn today_the_action_in_use_is_grey_and_the_take_button_is_the_accent() {
        for skin in skins(false) {
            let p = skin.look;
            let (chosen, ink) = skin.button(true, false, Touch::Rest, 28.0);
            assert_eq!((chosen.fill, chosen.radius, ink), (skin.veil(0.17), tokens::RADIUS_CTL, p.fg));
            assert_eq!(skin.button(false, false, Touch::Rest, 28.0).0.fill, Color::TRANSPARENT);
            assert_eq!(skin.button(true, true, Touch::Rest, 28.0).0.fill, p.accent);
            assert_eq!(skin.sign(true, false, p.fg), p.fg);
            assert_eq!(skin.solid(), if p.dark { TODAY_DARK } else { Color::WHITE });
            assert_eq!(skin.guide(30.0).2.top_left, 6.0);
        }
    }

    #[test]
    fn what_is_under_it_never_shows_through() {
        for skin in skins(true).into_iter().chain(skins(false)) {
            assert_eq!(skin.solid().a, 1.0);
            assert!(contrast(skin.look.fg, skin.solid()) >= 4.5);
        }
    }

    /// The action in use is grey, whatever the accent, and reads.
    #[test]
    fn drawn_the_action_in_use_is_flat_and_reads() {
        // Its colours are only in a build of its own (LUME_VISUAL).
        if !tokens::now().nevoa() {
            return;
        }
        for dark in [true, false] {
            for accent in [Color::from_rgb8(0x00, 0x6E, 0xCE), Color::from_rgb8(0xFF, 0xCC, 0x00), Color::from_rgb8(0x20, 0x20, 0x60)] {
                let skin = Skin::of(&Look::new(dark, accent, 1.0));
                for touch in [Touch::Rest, Touch::Over, Touch::Held] {
                    let (plate, ink) = skin.button(true, false, touch, 28.0);
                    assert_eq!((ink, plate.shadow), (skin.look.fg, Shadow::default()));
                    let c = contrast(ink, palette::atop(plate.fill, skin.solid()));
                    assert!(c >= 4.5, "{accent:?}, dark {dark}: {c}");
                    let c = contrast(skin.sign(true, false, ink), palette::atop(plate.fill, skin.solid()));
                    assert!(c >= 3.0, "the sign, {accent:?}, dark {dark}: {c}");
                }
                assert_eq!(skin.button(true, false, Touch::Rest, 28.0).0.fill, skin.look.control.row_on);
            }
        }
    }

    #[test]
    fn drawn_a_key_reads_on_the_button_it_is_on() {
        if !tokens::now().nevoa() {
            return;
        }
        for dark in [true, false] {
            for accent in [0x006ECE, 0xFFCC00, 0x202060_u32].map(|c| Color::from_rgb8((c >> 16) as u8, (c >> 8) as u8, c as u8)) {
                let skin = Skin::of(&Look::new(dark, accent, 1.0));
                for (on_accent, under) in [(true, accent), (false, skin.solid())] {
                    let (plate, ink, _) = skin.key(on_accent);
                    let c = contrast(ink, palette::atop(plate.fill, under));
                    assert!(c >= 4.5, "{accent:?}, dark {dark}, on the accent {on_accent}: {c}");
                }
            }
        }
    }

    #[test]
    fn drawn_the_handles_are_the_accent_with_a_ring_outside() {
        for skin in skins(true) {
            let ink = skin.ink();
            assert_eq!((ink.handle, ink.dim.a, ink.handle_out), (skin.look.accent, skin.look.sheet.scrim_capture.a, ink.handle_line_w));
        }
    }
}
