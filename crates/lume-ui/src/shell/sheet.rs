//! What a popup is on: a sheet, with cards and boxes on it. Each gives its
//! content the palette that reads there, so no program works that out:
//!
//! ```ignore
//! sheet(look, |p| column![title(p), card(p, |p| list(p)).padding(5)]).padding(20).width(384)
//! ```

use cosmic::Element;
use cosmic::iced::{Background, Border, Color, Length, Padding};
use cosmic::widget::container;
use lume_tokens::Set;

use crate::frame::framed;
use crate::palette::{FrameColors, Palette, Place, atop, shadow};
use crate::relief::{Relief, relief};
use crate::shell::button;
use crate::tokens;

/// The sheet of a popup, or of a dialog over everything. `palette` is the one
/// its surface draws with ([`crate::tone::look_for`]).
pub fn sheet<'a, M: 'a, E: Into<Element<'a, M>>>(palette: Palette, content: impl FnOnce(Palette) -> E) -> Sheet<'a, M> {
    let palette = palette.on_sheet();
    Sheet { content: content(palette).into(), palette, padding: Padding::ZERO, width: Length::Shrink, corners: None }
}

/// See [`sheet`].
#[allow(missing_debug_implementations)]
pub struct Sheet<'a, M> {
    content: Element<'a, M>,
    palette: Palette,
    padding: Padding,
    width: Length,
    corners: Option<f32>,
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

    pub fn view(self) -> Element<'a, M> {
        let (set, p) = (tokens::now(), self.palette);
        let content = inked(self.content, self.padding, self.width, &p);
        let bg = if set.nevoa() && p.place == Place::Solid { p.sheet.solid } else { p.card.bg };
        drawn(set, &p, content, self.corners.unwrap_or(set.sheet.radius), bg)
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
    let (t, c) = (&set.sheet, &p.sheet);
    if !set.nevoa() {
        // As the popups are framed: by the glass, or by their card.
        return match p.glass {
            Some(g) => framed(content, bg, radius, p.card.frame, g.contact[0]).and_shadow(g.contact[1]).into(),
            None => framed(content, bg, radius, p.card.frame, shadow(t.shadow_y, t.shadow_blur, p.card.shadow)).into(),
        };
    }
    // The line is laid over the panel, never see-through on its own.
    let frame = FrameColors { outer: atop(c.line, bg), inner: bg };
    framed(content, bg, radius, frame, shadow(t.shadow_y, t.shadow_blur, c.shadow))
        .and_shadow(shadow(t.contact_y, t.contact_blur, c.contact))
        .into()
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

/// A card's plate and its two shadows.
pub(crate) fn plate(set: &Set, p: &Palette) -> Relief {
    let (t, c) = (&set.sheet, &p.sheet);
    let fill = if p.place == Place::Solid { c.card_solid } else { c.card };
    Relief {
        fill: [fill; 3],
        shadows: [
            shadow(t.card_shadow_y, t.card_shadow_blur, c.card_shadow),
            shadow(t.card_contact_y, t.card_contact_blur, c.card_contact),
        ],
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
