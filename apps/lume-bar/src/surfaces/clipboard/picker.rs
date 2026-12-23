//! What the two pickers (clipboard, emoji) share: the shell's text metrics,
//! the search field's look and the selection plate that slides. And which look
//! they, the dictation's card, the player's and the copy toast are drawn in.

use std::borrow::Cow;
use std::time::Instant;

use cosmic::iced::widget::text::LineHeight;
use cosmic::iced::{Color, Font, font::Weight};
use cosmic::widget::text_input::Appearance;
use cosmic::widget::{self, icon};
use lume_ui::palette::Place;
use lume_ui::tokens;

use crate::surfaces::kit::{self, nevoa};
use crate::{Look, symbols};

/// What a list's plates and lines are, in the look in use.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Skin {
    /// The chosen row's or cell's plate, and its edge.
    pub selection: Color,
    pub selection_edge: Color,
    /// What the chosen one takes over its plate under the pointer.
    pub selection_hover: Color,
    /// Under the pointer, what is not chosen.
    pub hover: Color,
    /// Behind a picture until it is there, and around it.
    pub mat: Color,
    pub mat_edge: Color,
    /// Between two parts, and around a row's tile.
    pub line: Color,
    pub tile: Color,
    pub tile_edge: Color,
    /// The corners: a row's plate, its tile, a picture, an emoji's cell, a
    /// category's plate, a small round button's.
    pub row: f32,
    pub tile_radius: f32,
    pub picture: f32,
    pub cell: f32,
    pub tab: f32,
    pub button: f32,
}

impl Skin {
    pub fn of(look: &Look) -> Skin {
        if nevoa() {
            let (c, t) = (&look.control, &tokens::now().control);
            return Skin {
                selection: c.row_on,
                selection_edge: Color::TRANSPARENT,
                selection_hover: kit::more(c.row_on_hover, c.row_on),
                hover: c.fill,
                mat: c.fill,
                mat_edge: c.line,
                line: c.line,
                tile: if look.place == Place::Solid { look.sheet.card_solid } else { look.sheet.card },
                tile_edge: c.line,
                row: t.radius,
                tile_radius: t.radius,
                picture: t.radius,
                cell: t.radius,
                tab: t.radius,
                button: t.radius_small,
            };
        }
        let veil = |dark: f32, light: f32| {
            if look.dark { Color::from_rgba(1.0, 1.0, 1.0, dark) } else { Color::from_rgba(0.0, 0.0, 0.0, light) }
        };
        Skin {
            // Spotlight's veil and the CC tiles' edge.
            selection: veil(0.14, 0.075),
            selection_edge: look.card.edge,
            selection_hover: Color::TRANSPARENT,
            hover: veil(0.07, 0.035),
            mat: veil(0.05, 0.035),
            mat_edge: veil(0.10, 0.08),
            line: look.card.divider,
            tile: look.plate,
            tile_edge: look.card.edge,
            row: 11.0,
            tile_radius: 7.0,
            picture: 10.0,
            cell: 8.0,
            tab: 14.0,
            button: 13.0,
        }
    }
}

/// The bar's symbol `name` for a button of the shell, which gives it its ink.
pub fn symbol(name: &str) -> icon::Handle {
    icon::Handle::new(true, icon::Data::Svg(symbols::get(name)))
}

/// Qt's line for the UI font: ascent and descent each rounded.
pub fn line_px(px: f32) -> f32 {
    (px * 1984.0 / 2048.0).round() + (px * 494.0 / 2048.0).round()
}

pub fn font(weight: Weight) -> Font {
    Font { weight, ..cosmic::font::default() }
}

/// A StyledText: Medium (Theme.fontWeightUi) on Qt's line height.
pub fn label<'a>(s: impl Into<Cow<'a, str>> + 'a, px: f32, color: Color) -> widget::Text<'a, cosmic::Theme> {
    let scaled = lume_ui::text::px(px);
    widget::text(s)
        .size(scaled)
        .font(font(Weight::Medium))
        .line_height(LineHeight::Absolute(line_px(scaled).into()))
        .class(cosmic::style::Text::Color(color))
}

/// Theme.danger (the palette's is the system red).
pub fn danger(look: &Look) -> Color {
    if look.dark { Color::from_rgb8(0xFF, 0x6B, 0x6B) } else { Color::from_rgb8(0xD3, 0x2F, 0x2F) }
}

/// Theme.navaKindFg.
pub fn kind_fg(look: &Look) -> Color {
    if look.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.45) } else { Color::from_rgba(0.30, 0.30, 0.38, 0.55) }
}

/// A bare TextInput in the shell's colours. libcosmic's Inline takes the
/// system theme's, and paints a plate under the pointer.
pub fn search_style(look: &Look) -> cosmic::theme::TextInput {
    let on_accent = if nevoa() { look.control.on_accent } else { look.fg_on_accent };
    let (fg, hint, accent) = (look.fg, look.fg_subtle, look.accent);
    let state = move || {
        Box::new(move |_: &cosmic::Theme| Appearance {
            background: Color::TRANSPARENT.into(),
            border_radius: 0.0.into(),
            border_width: 0.0,
            border_offset: None,
            border_color: Color::TRANSPARENT,
            icon_color: None,
            text_color: Some(fg),
            placeholder_color: hint,
            selected_text_color: on_accent,
            selected_fill: accent,
            label_color: fg,
        }) as Box<dyn Fn(&cosmic::Theme) -> Appearance>
    };
    cosmic::theme::TextInput::Custom {
        active: state(),
        error: state(),
        hovered: state(),
        focused: state(),
        disabled: state(),
    }
}

/// The selection plate's position (selHl): it slides to a new cell (animQuick,
/// OutCubic) and snaps when the list itself changed.
#[derive(Default)]
pub struct Slide {
    from: (f32, f32),
    to: (f32, f32),
    start: Option<Instant>,
    t: f32,
}

impl Slide {
    pub fn go(&mut self, to: (f32, f32), animate: bool) {
        if !animate {
            *self = Slide { from: to, to, start: None, t: 1.0 };
        } else if to != self.to {
            *self = Slide { from: self.at(), to, start: Some(Instant::now()), t: 0.0 };
        }
    }

    pub fn tick(&mut self) {
        if let Some(start) = self.start {
            self.t = (start.elapsed().as_secs_f32() * 1000.0 / lume_ui::anim::QUICK as f32).min(1.0);
            if self.t >= 1.0 {
                self.start = None;
            }
        }
    }

    pub fn running(&self) -> bool {
        self.start.is_some()
    }

    pub fn at(&self) -> (f32, f32) {
        let k = lume_ui::anim::ease::out_cubic(self.t);
        (self.from.0 + (self.to.0 - self.from.0) * k, self.from.1 + (self.to.1 - self.from.1) * k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Today's plates are what they were, to the hundredth.
    #[test]
    fn todays_skin_is_the_one_it_had() {
        if nevoa() {
            return;
        }
        for dark in [true, false] {
            let look = Look::new(dark, Color::from_rgb8(0x0A, 0x84, 0xFF), 1.0);
            let s = Skin::of(&look);
            let ink = if dark { 1.0 } else { 0.0 };
            let a = if dark { [0.14, 0.07, 0.05, 0.10] } else { [0.075, 0.035, 0.035, 0.08] };
            assert_eq!(s.selection_hover, Color::TRANSPARENT);
            assert_eq!([s.selection, s.hover, s.mat, s.mat_edge], a.map(|a| Color::from_rgba(ink, ink, ink, a)));
            assert_eq!([s.row, s.tile_radius, s.picture, s.cell, s.tab, s.button], [11.0, 7.0, 10.0, 8.0, 14.0, 13.0]);
            assert_eq!((s.line, s.tile, s.tile_edge), (look.card.divider, look.plate, look.card.edge));
        }
    }

    /// The new look's come from the shell: its veils, its line, its corners.
    #[test]
    fn the_new_skin_is_the_shells() {
        if !nevoa() {
            return;
        }
        let t = &tokens::now().control;
        for dark in [true, false] {
            let look = Look::new(dark, Color::from_rgb8(0x0A, 0x84, 0xFF), 1.0);
            let (s, c) = (Skin::of(&look), &look.control);
            assert_eq!([s.selection, s.hover, s.mat], [c.row_on, c.fill, c.fill]);
            let pointed = lume_ui::palette::atop(s.selection_hover, s.selection);
            assert!((pointed.a - c.row_on_hover.a).abs() < 1e-3, "{pointed:?}");
            assert_eq!([s.line, s.mat_edge, s.tile_edge], [c.line; 3]);
            assert_eq!(s.selection_edge, Color::TRANSPARENT);
            // The chosen one shows over the one under the pointer.
            assert!(s.selection.a > s.hover.a);
            assert_eq!([s.row, s.tile_radius, s.picture, s.cell, s.tab], [t.radius; 5]);
            assert_eq!(s.button, t.radius_small);
        }
    }

    /// Words at 4.5:1 and marks at 3:1 on the chosen row, under the pointer as
    /// well, on the page and on the glass over the worst wallpaper; so is the
    /// cross that removes it, on a veil of its own over that.
    #[test]
    fn the_chosen_row_reads() {
        use lume_ui::palette::{atop, contrast};
        if !nevoa() {
            return;
        }
        for dark in [true, false] {
            for accent in [Color::from_rgb8(0x00, 0x6E, 0xCE), lume_ui::theme::accent(None, dark)] {
                let page = Look::new(dark, accent, 1.0);
                let glass = Look::new_with_blur(dark, accent, 1.0, true)
                    .with_popup_material(Some(lume_ui::palette::POPUP_OPACITY_DEFAULT))
                    .popup_look(if dark { 1.0 } else { 0.0 })
                    .on_sheet();
                let behind = if dark { Color::WHITE } else { Color::BLACK };
                for (look, under) in [(page, page.sheet.solid), (glass, atop(glass.card.bg, behind))] {
                    let s = Skin::of(&look);
                    let c = &look.control;
                    let least = |ink: Color, veil: Color, least: f64, what: &str| {
                        let got = contrast(ink, atop(veil, under));
                        assert!(got >= least - 0.02, "{what}, dark {dark}, {accent:?}, {:?}: {got:.2}", look.place);
                    };
                    let pointed = atop(s.selection_hover, s.selection);
                    least(look.fg, pointed, 4.5, "the title");
                    least(look.subtle_on(s.selection), s.selection, 4.5, "the second line");
                    least(look.subtle_on(s.selection), Color::TRANSPARENT, 4.5, "the second line, not chosen");
                    least(look.fg, atop(c.row_on_hover, s.selection), 3.0, "the cross");
                    least(kit::accent_ink(&look, pointed), pointed, 3.0, "a category, pointed");
                    least(kit::accent_ink(&look, pointed), s.selection, 3.0, "a category");
                    for plate in [c.row_on, c.row_on_hover, c.row_on_pressed] {
                        least(look.mark(), plate, 3.0, "a mode that is on");
                    }
                    least(kit::accent_ink(&look, s.mat), s.mat, 3.0, "a note with no cover");
                }
            }
        }
    }

    #[test]
    fn qt_lines() {
        assert_eq!([11.0, 12.0, 13.0, 19.0].map(line_px), [14.0, 15.0, 16.0, 23.0]);
    }

    #[test]
    fn slide_snaps_then_slides() {
        let mut s = Slide::default();
        s.go((0.0, 45.0), false);
        assert!(!s.running() && s.at() == (0.0, 45.0));
        s.go((0.0, 90.0), true);
        assert!(s.running() && s.at() == (0.0, 45.0));
        std::thread::sleep(std::time::Duration::from_millis(lume_ui::anim::QUICK + 5));
        s.tick();
        assert!(!s.running() && s.at() == (0.0, 90.0));
    }
}
