//! What a popup is on: a sheet, with cards and boxes on it. Each gives its
//! content the palette that reads there, so no program works that out:
//!
//! ```ignore
//! sheet(look, |p| column![title(p), card(p, |p| list(p)).padding(5)]).padding(20).width(384)
//! ```

use cosmic::Element;
use cosmic::iced::{Background, Border, Color, Length, Padding, Shadow};
use cosmic::widget::container;
use lume_tokens::Set;

use crate::frame::framed;
use crate::palette::{FrameColors, Palette, Place, mix_shadow, popup_shadow_ceiling, shadow};
use crate::relief::{Relief, relief};
use crate::shell::button;
use crate::tokens;

/// The sheet of a popup, or of a dialog over everything. `palette` is the one
/// its surface draws with ([`crate::tone::look_for`]).
pub fn sheet<'a, M: 'a, E: Into<Element<'a, M>>>(palette: Palette, content: impl FnOnce(Palette) -> E) -> Sheet<'a, M> {
    let palette = palette.on_sheet();
    Sheet { content: content(palette).into(), palette, padding: Padding::ZERO, width: Length::Shrink, corners: None, low: 0.0 }
}

/// See [`sheet`].
#[allow(missing_debug_implementations)]
pub struct Sheet<'a, M> {
    content: Element<'a, M>,
    palette: Palette,
    padding: Padding,
    width: Length,
    corners: Option<f32>,
    low: f32,
}

impl<'a, M: 'a> Sheet<'a, M> {
    #[must_use]
    pub fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.padding = padding.into();
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    /// With a menu's corners.
    #[must_use]
    pub fn menu(self) -> Self {
        self.corners(tokens::now().menu.card_radius)
    }

    /// With the corners of a token of its own: the Dock's, a name's.
    #[must_use]
    pub fn corners(mut self, radius: f32) -> Self {
        self.corners = Some(radius);
        self
    }

    /// Casting only what a card does, for sheets one under the other, whose
    /// own shadows would add up between them. In `hoje` it is as any other.
    #[must_use]
    pub fn low(self) -> Self {
        self.lowered(1.0)
    }

    /// On its way from a sheet's shadows, at `0`, to a card's, at `1` (see
    /// [`Sheet::low`]), for one that others come under.
    #[must_use]
    pub fn lowered(mut self, t: f32) -> Self {
        self.low = t;
        self
    }

    pub fn view(self) -> Element<'a, M> {
        let (set, p) = (tokens::now(), self.palette);
        let content = inked(self.content, self.padding, self.width, &p);
        let bg = if p.nevoa && p.place == Place::Solid { p.sheet.solid } else { p.card.bg };
        let sheet = framed_as(set, &p, content, self.corners.unwrap_or(set.sheet.radius), bg, self.low);
        if bg.a >= 1.0 { crate::told::hides(sheet) } else { sheet }
    }
}

/// `content` laid out, in the ink of `p` where it names none.
fn inked<'a, M: 'a>(content: Element<'a, M>, padding: Padding, width: Length, p: &Palette) -> Element<'a, M> {
    let ink = p.fg;
    container(content)
        .padding(padding)
        .width(width)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            text_color: Some(ink),
            icon_color: Some(ink),
            ..Default::default()
        })))
        .into()
}

/// The sheet itself: its panel, its line and its shadows.
pub(crate) fn drawn<'a, M: 'a>(set: &Set, p: &Palette, content: Element<'a, M>, radius: f32, bg: Color) -> Element<'a, M> {
    framed_as(set, p, content, radius, bg, 0.0)
}

fn framed_as<'a, M: 'a>(set: &Set, p: &Palette, content: Element<'a, M>, radius: f32, bg: Color, low: f32) -> Element<'a, M> {
    let (t, c) = (&set.sheet, &p.sheet);
    if !p.nevoa {
        // As the popups are framed: by the glass, or by their card.
        return match p.glass {
            Some(g) => framed(content, bg, radius, p.card.frame, g.contact[0]).and_shadow(g.contact[1]).into(),
            None => framed(content, bg, radius, p.card.frame, shadow(t.shadow_y, t.shadow_blur, p.card.shadow)).into(),
        };
    }
    // No rim: over the panel it would be a second line, more opaque than the
    // sheet.
    let frame = FrameColors::line(c.line);
    let [wide, contact] = part_way(set, p, low);
    framed(content, bg, radius, frame, wide).and_shadow(contact).into()
}

/// The two shadows of a sheet of `nevoa`, the wide one and that of contact,
/// for one a program draws itself; on the popups' material, only as dark as
/// lume-comp takes for shadow.
pub fn shadows(p: &Palette) -> [Shadow; 2] {
    cast(tokens::now(), p, false)
}

/// The two shadows of a sheet of `nevoa`, as `low` as [`Sheet::lowered`] has it.
/// At either end they are only as dark as lume-comp takes for shadow, and so is
/// all between: going the same way, what they add up to goes that way too, and
/// going apart it stays under the darker end.
fn part_way(set: &Set, p: &Palette, low: f32) -> [Shadow; 2] {
    let [sheet, card] = [false, true].map(|low| cast(set, p, low));
    [mix_shadow(sheet[0], card[0], low), mix_shadow(sheet[1], card[1], low)]
}

/// The two shadows of a sheet of `nevoa`, or of a `low` one, a card's: on
/// glass, only as dark as lume-comp takes for shadow.
fn cast(set: &Set, p: &Palette, low: bool) -> [Shadow; 2] {
    let (t, c) = (&set.sheet, &p.sheet);
    let (wide, contact) = if low { (c.card_shadow, c.card_contact) } else { (c.shadow, c.contact) };
    let k = p.glass.map_or(1.0, |g| shade_share(g.opacity / set.popup_glass.opacity, popup_shadow_ceiling(g.opacity), wide.a, contact.a));
    let shade = |color: Color| Color { a: color.a * k, ..color };
    if low {
        [shadow(t.card_shadow_y, t.card_shadow_blur, shade(wide)), shadow(t.card_contact_y, t.card_contact_blur, shade(contact))]
    } else {
        [shadow(t.shadow_y, t.shadow_blur, shade(wide)), shadow(t.contact_y, t.contact_blur, shade(contact))]
    }
}

/// How much of its two shadows a sheet of glass keeps: as much as it is
/// `clearer` than the drawing's, and no more than `ceiling` at its edge, for
/// lume-comp tells a sheet from its shadows by how opaque a pixel is.
fn shade_share(clearer: f32, ceiling: f32, large: f32, contact: f32) -> f32 {
    let k = clearer.min(1.0);
    let both = at_edge(k * large, k * contact);
    if both <= ceiling { k } else { k * ceiling / both }
}

/// Two shadows just out of what casts them, where each is at most half of
/// itself.
fn at_edge(large: f32, contact: f32) -> f32 {
    let (a, b) = (0.5 * large, 0.5 * contact);
    a + b - a * b
}

/// A card on a sheet, or on the page of a window.
pub fn card<'a, M: 'a, E: Into<Element<'a, M>>>(palette: Palette, content: impl FnOnce(Palette) -> E) -> Card<'a, M> {
    let palette = palette.on_card();
    Card { content: content(palette).into(), palette, padding: Padding::ZERO, width: Length::Shrink }
}

/// See [`card`].
#[allow(missing_debug_implementations)]
pub struct Card<'a, M> {
    content: Element<'a, M>,
    palette: Palette,
    padding: Padding,
    width: Length,
}

impl<'a, M: 'a> Card<'a, M> {
    #[must_use]
    pub fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.padding = padding.into();
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    pub fn view(self) -> Element<'a, M> {
        let (set, p) = (tokens::now(), self.palette);
        let content = inked(self.content, self.padding, self.width, &p);
        relief(content, plate(set, &p), set.sheet.card_radius).into()
    }
}

/// A card's plate, its line in `nevoa`, and its two shadows.
pub(crate) fn plate(set: &Set, p: &Palette) -> Relief {
    let (t, c) = (&set.sheet, &p.sheet);
    let fill = if p.place == Place::Solid { c.card_solid } else { c.card };
    Relief {
        fill: [fill; 3],
        shadows: [
            shadow(t.card_shadow_y, t.card_shadow_blur, c.card_shadow),
            shadow(t.card_contact_y, t.card_contact_blur, c.card_contact),
        ],
        wire: if p.nevoa { c.line } else { Color::TRANSPARENT },
        ..button::lifted(set, p)
    }
}

/// A box of what is only read: sunken, with no shadow.
pub fn inset<'a, M: 'a>(content: impl Into<Element<'a, M>>, palette: Palette) -> Element<'a, M> {
    let (fill, radius) = (palette.control.fill, tokens::now().sheet.inset_radius);
    container(content)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

impl<'a, M: 'a> From<Sheet<'a, M>> for Element<'a, M> {
    fn from(s: Sheet<'a, M>) -> Self {
        s.view()
    }
}

impl<'a, M: 'a> From<Card<'a, M>> for Element<'a, M> {
    fn from(c: Card<'a, M>) -> Self {
        c.view()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// lume-comp takes a pixel this opaque for the sheet: a shadow, never.
    #[test]
    fn the_shadows_are_never_taken_for_the_sheet() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for dark in [true, false] {
            let p = Palette::of(&set, dark, set_accent(&set, dark), 1.0, true);
            for opacity in [0.2, 0.55, set.popup_glass.opacity, 1.0] {
                let (ceiling, large, contact) = (popup_shadow_ceiling(opacity), p.sheet.shadow.a, p.sheet.contact.a);
                let k = shade_share(opacity / set.popup_glass.opacity, ceiling, large, contact);
                assert!(at_edge(k * large, k * contact) <= ceiling + 1e-4, "dark {dark} at {opacity}");
                assert_eq!(k == 1.0, opacity >= set.popup_glass.opacity, "as the drawing has them: {opacity}");
            }
        }
    }

    /// Whole at either end, and at no point between them taken for the sheet.
    #[test]
    fn a_sheet_on_its_way_down_casts_only_shadows() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for dark in [true, false] {
            for opacity in [0.2, 0.4, 0.55, set.popup_glass.opacity, 1.0] {
                let p = Palette::of(&set, dark, set_accent(&set, dark), 1.0, true);
                let glass = p.with_popup_material(Some(opacity)).popup_look_of(&set, p.popup_tone());
                let ceiling = popup_shadow_ceiling(glass.glass.expect("glass").opacity);
                let [sheet, card] = [false, true].map(|low| cast(&set, &glass, low));
                assert_eq!((part_way(&set, &glass, 0.0), part_way(&set, &glass, 1.0)), (sheet, card));
                for step in 0..=100 {
                    let [wide, contact] = part_way(&set, &glass, step as f32 / 100.0).map(|s| s.color.a);
                    assert!(at_edge(wide, contact) <= ceiling + 1e-4, "dark {dark} at {opacity}, {step} %: {wide} {contact}");
                }
                let half = part_way(&set, &glass, 0.5)[0];
                assert!((half.blur_radius - (sheet[0].blur_radius + card[0].blur_radius) / 2.0).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn the_shadows_given_are_those_drawn() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for dark in [true, false] {
            let p = Palette::of(&set, dark, set_accent(&set, dark), 1.0, true);
            assert_eq!(cast(&set, &p, false).map(|s| s.color), [p.sheet.shadow, p.sheet.contact], "solid: whole");
            let glass = p.with_popup_material(Some(0.4)).popup_look_of(&set, p.popup_tone());
            let [wide, contact] = cast(&set, &glass, false).map(|s| s.color.a);
            assert!(wide < glass.sheet.shadow.a && at_edge(wide, contact) <= popup_shadow_ceiling(0.4) + 1e-4, "dark {dark}");
        }
    }

    /// Over a bright ground and a dark one, from the middle of a side in to the
    /// middle of the sheet, but for the line: the ground is seen through each
    /// pixel as much as through any other.
    #[test]
    fn a_sheet_of_glass_is_as_opaque_at_its_edge_as_in_its_middle() {
        use cosmic::iced::advanced::renderer::{Headless, Style};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        use cosmic::iced::{Size, mouse};
        const AT: usize = 40;
        let room = Size::new(240.0, 160.0);
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for dark in [true, false] {
            let base = Palette::of(&set, dark, set_accent(&set, dark), 1.0, true).with_popup_material(Some(set.popup_glass.opacity));
            let p = base.popup_look_of(&set, base.popup_tone()).on_sheet();
            assert!(p.card.bg.a < 1.0);
            let mut seen: Vec<Vec<u8>> = Vec::new();
            for ground in [Color::WHITE, Color::BLACK] {
                let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
                let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
                let hole = cosmic::widget::Space::new().width(160).height(80);
                let sheet: Element<'_, ()> = container(drawn(&set, &p, hole.into(), 24.0, p.card.bg)).padding(AT as f32).into();
                let mut ui = UserInterface::build(sheet, room, Cache::default(), &mut renderer);
                let style = Style { icon_color: p.fg, text_color: p.fg, scale_factor: 1.0 };
                ui.draw(&mut renderer, &cosmic::theme::Theme::dark(), &style, mouse::Cursor::Unavailable);
                let rgba = renderer.screenshot(Size::new(240, 160), 1.0, ground);
                let at = |x: usize| <[u8; 3]>::try_from(&rgba[(80 * 240 + x) * 4..][..3]).unwrap();
                let middle = at(120);
                for x in AT + 1..120 {
                    let off = at(x).iter().zip(middle).map(|(a, b)| a.abs_diff(b)).max().unwrap();
                    assert!(off <= 2, "dark {dark}, on {ground:?}, {} px in: {:?}, the sheet is {middle:?}", x - AT, at(x));
                }
                assert_ne!(at(AT), middle, "the line");
                seen.push(rgba.to_vec());
            }
            // At a corner, from what shows of the white and of the black: no
            // pixel of the sheet lets more through than its middle, and none
            // in from the line less.
            let opacity = |x: usize, y: usize| {
                let at = (y * 240 + x) * 4;
                1.0 - (f32::from(seen[0][at]) - f32::from(seen[1][at])) / 255.0
            };
            let middle = opacity(120, 80);
            for (x, y) in (AT..AT + 24).flat_map(|x| (AT..AT + 24).map(move |y| (x, y))) {
                let to = |v: usize| (AT + 24) as f32 - (v as f32 + 0.5);
                let deep = 24.0 - to(x).hypot(to(y));
                let a = opacity(x, y);
                assert!(deep < 0.75 || a >= middle - 0.03, "dark {dark}, {deep:.2} px in: {a:.2}, the sheet {middle:.2}");
                assert!(deep < 2.0 || (a - middle).abs() <= 0.02, "dark {dark}, {deep:.2} px in: {a:.2}, the sheet {middle:.2}");
            }
        }
    }

    /// The values are the drawing's, of a card and of a sheet.
    #[test]
    fn a_low_sheet_casts_what_a_card_does_and_no_more_than_glass_takes() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for dark in [true, false] {
            let solid = Palette::of(&set, dark, set_accent(&set, dark), 1.0, true);
            assert_eq!(cast(&set, &solid, true), plate(&set, &solid).shadows, "dark {dark}");
            let of = |low: bool| cast(&set, &solid, low).map(|s| (s.offset.y, s.blur_radius));
            assert_eq!((of(false), of(true)), ([(8.0, 24.0), (1.0, 2.0)], [(3.0, 9.0), (1.0, 1.5)]));
            for opacity in [0.2, 0.55, set.popup_glass.opacity, 1.0] {
                let glass = solid.with_popup_material(Some(opacity)).popup_look_of(&set, solid.popup_tone());
                for low in [true, false] {
                    let [wide, contact] = cast(&set, &glass, low).map(|s| s.color.a);
                    assert!(at_edge(wide, contact) <= popup_shadow_ceiling(opacity) + 1e-4, "dark {dark}, low {low}, at {opacity}");
                }
            }
        }
    }

    fn set_accent(set: &Set, dark: bool) -> Color {
        match set.palette.accent.get(dark) {
            lume_tokens::Paint::Color { opaque, .. } => tokens::color(opaque),
            _ => unreachable!(),
        }
    }
}
