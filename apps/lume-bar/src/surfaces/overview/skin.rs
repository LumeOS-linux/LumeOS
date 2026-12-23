//! How the overview's pieces look. The one place of it that knows there are
//! two looks ([`Skin::of`]): the view only asks. Today's goes away with
//! `hoje`.

use cosmic::iced::Color;
use lume_shell_core::overview as ov;
use lume_ui::palette::Place;
use lume_ui::text::Style;
use lume_ui::tokens;

use crate::Look;
use crate::surfaces::kit;

/// A plate: its fill, its line and how wide this is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub fill: Color,
    pub line: Color,
    pub line_w: f32,
}

impl Face {
    const fn new(fill: Color, line: Color, line_w: f32) -> Face {
        Face { fill, line, line_w }
    }
}

/// What a box of the grid is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plot {
    /// With a window on it.
    Busy,
    /// A workspace, or the special one, with nothing on it.
    Free,
    /// The «+».
    Add,
}

/// A column's card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Apart,
    /// Linked, and a click under the pointer would bring it on screen.
    Coming,
    /// Linked and on screen.
    Shown,
}

/// The number of a box, by what is on that workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    Focused,
    OnScreen,
    /// Nothing there: it does not exist yet.
    Faint,
    Other,
}

#[derive(Clone, Copy)]
pub struct Skin {
    look: Look,
    drawn: bool,
}

fn at(a: f32, c: Color) -> Color {
    Color { a, ..c }
}

impl Skin {
    pub fn of(look: &Look) -> Skin {
        let drawn = kit::nevoa();
        Skin { look: if drawn { look.on_sheet() } else { *look }, drawn }
    }

    /// Today's veil: the ink of the theme, this opaque.
    fn veil(&self, a: f32) -> Color {
        if self.look.dark { at(a, Color::WHITE) } else { at(a * 0.75, Color::BLACK) }
    }

    /// The faintest ink.
    pub fn faint(&self) -> Color {
        let p = &self.look;
        if self.drawn { p.control.ink_3 } else { at(p.fg_subtle.a * 0.7, p.fg_subtle) }
    }

    /// What an empty box says, and its number. On the brighter card of a column in use the
    /// fainter inks do not read (3.4:1 and 3.6:1 in the dark).
    pub fn empty(&self, lit: bool, column: Column) -> Color {
        let p = &self.look;
        match (lit, column) {
            (_, Column::Shown | Column::Coming) if self.drawn => p.fg,
            (true, _) => p.fg_subtle,
            _ => self.faint(),
        }
    }

    fn line(&self) -> Color {
        if self.drawn { self.look.control.line } else { self.veil(0.14) }
    }

    pub fn column(&self, state: Column) -> Face {
        if self.drawn {
            let c = &self.look.control;
            return match state {
                Column::Shown => Face::new(c.fill_2, c.ink_3, 1.0),
                Column::Coming => Face::new(c.fill_2, c.line, 1.0),
                Column::Apart => Face::new(c.fill, Color::TRANSPARENT, 0.0),
            };
        }
        match state {
            Column::Shown => Face::new(self.veil(0.085), self.veil(0.32), 1.0),
            Column::Coming => Face::new(self.veil(0.06), self.line(), 1.0),
            Column::Apart => Face::new(self.veil(0.03), Color::TRANSPARENT, 0.0),
        }
    }

    pub fn column_radius(&self) -> f32 {
        if self.drawn { tokens::now().menu.card_radius } else { ov::BOX_ROUND + ov::GAP }
    }

    /// A box's corners, on one of `w` by `h`.
    pub fn box_radius(&self, w: f32, h: f32) -> f32 {
        if self.drawn { tokens::now().control.radius.min(w / 2.0).min(h / 2.0) } else { ov::box_radius(w, h) }
    }

    pub fn window_radius(&self) -> f32 {
        if self.drawn { tokens::now().control.radius } else { super::WIN_RADIUS }
    }

    /// `lit`: under the pointer, or picked with the keys.
    pub fn fill(&self, what: Plot, lit: bool) -> Color {
        let p = &self.look;
        match (what, lit) {
            (_, true) if self.drawn => p.control.hover,
            (_, true) => p.button_hover,
            (Plot::Add, _) => Color::TRANSPARENT,
            (Plot::Busy | Plot::Free, _) if self.drawn => p.control.fill,
            (Plot::Busy, _) => self.veil(0.045),
            (Plot::Free, _) => p.button,
        }
    }

    /// A box's edge, over its windows.
    pub fn edge(&self, focused: bool, on_screen: bool, hovered: bool) -> Face {
        let p = &self.look;
        let line = if focused || on_screen {
            p.accent
        } else if hovered {
            p.fg_subtle
        } else {
            self.line()
        };
        // Drawn, the box itself is brighter under the pointer.
        let wash = if hovered && !self.drawn { self.veil(0.05) } else { Color::TRANSPARENT };
        Face::new(wash, line, if focused { 2.0 } else { 1.0 })
    }

    /// Around the box the keys picked.
    pub fn halo(&self) -> Face {
        let ink = self.look.fg;
        Face::new(Color::TRANSPARENT, if self.drawn { ink } else { at(0.85, ink) }, 2.0)
    }

    /// The line around a window.
    pub fn window(&self, hovered: bool) -> Face {
        let line = if self.drawn { self.line() } else { self.veil(0.32) };
        if hovered { Face::new(Color::TRANSPARENT, self.look.accent, 2.0) } else { Face::new(Color::TRANSPARENT, line, 1.0) }
    }

    /// Under a window with no capture yet.
    pub fn backing(&self) -> Color {
        if self.drawn { self.look.sheet.solid } else { self.look.button_hover }
    }

    /// A link's button, at rest, under the pointer and pressed; its glyph.
    pub fn link(&self, linked: bool) -> ([Color; 3], Color) {
        let p = &self.look;
        let ink = match linked {
            true if self.drawn => p.mark(),
            true => p.accent,
            false => self.faint(),
        };
        let fills = if self.drawn {
            let c = &p.control;
            [if linked { c.row_on } else { Color::TRANSPARENT }, if linked { c.row_on_hover } else { c.hover }, if linked { c.row_on_pressed } else { c.pressed }]
        } else if linked {
            [self.veil(0.16), self.veil(0.24), self.veil(0.17)]
        } else {
            [Color::TRANSPARENT, self.veil(0.09), self.veil(0.17)]
        };
        (fills, ink)
    }

    /// A box's number: its plate and its ink.
    pub fn badge(&self, what: Badge) -> (Face, Color) {
        let p = &self.look;
        let ground = if self.drawn { p.sheet.solid } else { at(0.85, p.card.bg) };
        let none = Color::TRANSPARENT;
        match what {
            Badge::Focused => (Face::new(p.accent, none, 0.0), if self.drawn { p.control.on_accent } else { p.fg_on_accent }),
            // Its plate is solid: an accent picked in Settings goes lighter or
            // darker until it reads there. Today's is as it is.
            Badge::OnScreen => (Face::new(ground, p.accent, 1.0), Look { place: Place::Solid, glass: None, ..*p }.accent_text()),
            Badge::Faint => (Face::new(none, none, 0.0), self.faint()),
            Badge::Other => (Face::new(ground, none, 0.0), p.fg),
        }
    }

    /// Its inset at the sides.
    pub fn badge_pad(&self) -> u16 {
        if self.drawn { 5 } else { 4 }
    }

    /// A word of the grid: today's, or the drawn one, with a capital as in every other label.
    pub fn word(&self, today: &'static str, drawn: &'static str) -> &'static str {
        if self.drawn { drawn } else { today }
    }

    /// A monitor's size, in two lines where `room` is too narrow for one: a
    /// large letter took it over the edge of the first box.
    pub fn size(&self, (w, h): (f32, f32), room: f32) -> String {
        let one = format!("{}×{}", w.round(), h.round());
        if self.drawn && kit::text_width(&one, Style::Footnote.size(), cosmic::font::default()) > room {
            format!("{} ×\n{}", w.round(), h.round())
        } else {
            one
        }
    }

    /// What an empty box, a row's name or its size says.
    pub fn say<'a>(&self, s: impl Into<std::borrow::Cow<'a, str>> + 'a, small: bool, ink: Color) -> lume_ui::text::Text<'a> {
        let style = if small { Style::Footnote } else { Style::Callout };
        let t = if self.drawn {
            lume_ui::text::text(s, style)
        } else {
            // The same sizes, with the font's own line.
            cosmic::widget::text(s).size(style.size())
        };
        t.class(cosmic::style::Text::Color(ink))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_ui::palette::{atop, contrast};

    fn skins() -> Vec<(bool, Skin, Skin)> {
        [true, false]
            .map(|dark| {
                let look = Look::new(dark, Color::from_rgb8(0x41, 0x49, 0xBE), 1.0);
                (dark, Skin { look, drawn: false }, Skin { look, drawn: true })
            })
            .into()
    }

    #[test]
    fn today_a_box_is_as_it_was() {
        for (dark, today, _) in skins() {
            let veil = |a: f32| if dark { Color::from_rgba(1.0, 1.0, 1.0, a) } else { Color::from_rgba(0.0, 0.0, 0.0, a * 0.75) };
            assert_eq!(today.fill(Plot::Busy, false), veil(0.045));
            assert_eq!(today.fill(Plot::Free, false), today.look.button);
            assert_eq!(today.edge(false, false, true), Face::new(veil(0.05), today.look.fg_subtle, 1.0));
            assert_eq!(today.column(Column::Shown), Face::new(veil(0.085), veil(0.32), 1.0));
            assert_eq!(today.window(false).line, veil(0.32));
            assert_eq!(today.box_radius(300.0, 200.0), ov::BOX_ROUND);
        }
    }

    #[test]
    fn a_size_too_wide_for_its_column_takes_two_lines() {
        for (_, today, drawn) in skins() {
            let at = |skin: Skin, room| skin.size((2880.0, 1620.0), room);
            assert_eq!((at(drawn, 1000.0), at(drawn, 20.0)), ("2880×1620".into(), "2880 ×\n1620".into()));
            assert_eq!(at(today, 20.0), "2880×1620", "today's is as it was");
        }
    }

    /// Before: 3.3:1 in the dark, with the owner's accent.
    #[test]
    fn drawn_the_numbers_read_with_an_accent_picked_in_settings() {
        // Its colours are only in a build of its own (LUME_VISUAL).
        if !tokens::now().nevoa() {
            return;
        }
        for dark in [true, false] {
            let own = if dark { Color::from_rgb8(0xAB, 0xB1, 0xFF) } else { Color::from_rgb8(0x41, 0x49, 0xBE) };
            for accent in [own, Color::from_rgb8(0x00, 0x6E, 0xCE), Color::from_rgb8(0xFF, 0xCC, 0x00), Color::from_rgb8(0x20, 0x20, 0x60)] {
                let base = Look::new(dark, accent, 1.0);
                for look in [base, base.with_popup_material(Some(0.86)).popup_look(if dark { 1.0 } else { 0.0 })] {
                    let skin = Skin::of(&look);
                    for what in [Badge::Focused, Badge::OnScreen, Badge::Other] {
                        let (face, ink) = skin.badge(what);
                        let c = contrast(ink, Color { a: 1.0, ..face.fill });
                        assert!(c >= 4.5, "{what:?}, {accent:?}, dark {dark}: {c}");
                    }
                }
            }
        }
    }

    /// At the drawing's 86 %, over a wallpaper of white under the dark sheet
    /// and of black under the light one.
    #[test]
    fn drawn_an_empty_box_and_its_number_read_in_a_column_in_use() {
        // Its colours are only in a build of its own (LUME_VISUAL).
        if !tokens::now().nevoa() {
            return;
        }
        for dark in [true, false] {
            // The factory's, and the owner's.
            let own = if dark { Color::from_rgb8(0xAB, 0xB1, 0xFF) } else { Color::from_rgb8(0x41, 0x49, 0xBE) };
            for accent in [own, Color::from_rgb8(0x00, 0x6E, 0xCE)] {
                let look = Look::new(dark, accent, 1.0).with_popup_material(Some(0.86)).popup_look(if dark { 1.0 } else { 0.0 });
                let skin = Skin::of(&look);
                let under = if dark { Color::WHITE } else { Color::BLACK };
                for column in [Column::Shown, Column::Coming] {
                    for lit in [false, true] {
                        let plates = [look.card.bg, skin.column(column).fill, skin.fill(Plot::Free, lit)];
                        let ground = plates.into_iter().fold(under, |base, plate| atop(plate, base));
                        // Its number has no plate, and is in the same ink lit or not.
                        assert_eq!(skin.badge(Badge::Faint).0.fill, Color::TRANSPARENT);
                        for ink in [skin.empty(lit, column), skin.empty(false, column)] {
                            let c = contrast(ink, ground);
                            assert!(c >= 4.5, "{column:?}, lit {lit}, dark {dark}: {c}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn only_the_drawn_words_start_with_a_capital() {
        for (_, today, drawn) in skins() {
            assert_eq!([today, drawn].map(|s| s.word("special", "Special")), ["special", "Special"]);
        }
    }

    #[test]
    fn the_focused_box_the_shown_ones_and_the_rest_are_told_apart() {
        for (_, today, drawn) in skins() {
            for skin in [today, drawn] {
                let [focused, shown, rest] = [(true, true), (false, true), (false, false)].map(|(f, s)| skin.edge(f, s, false));
                assert_eq!((focused.line_w, shown.line_w, focused.line), (2.0, 1.0, shown.line));
                assert_ne!(shown.line, rest.line);
                assert_ne!(skin.badge(Badge::Focused), skin.badge(Badge::OnScreen));
                assert_ne!(skin.badge(Badge::OnScreen), skin.badge(Badge::Other));
            }
        }
    }
}
