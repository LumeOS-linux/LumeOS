//! A word or a number on a small plate: a count, a state. The values are
//! `[label]`.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::widget::text::{LineHeight, Wrapping};
use cosmic::iced::{Alignment, Background, Border, Color, Pixels};
use cosmic::widget::{self, container};

use crate::palette::{Palette, atop};
use crate::text::{self, Style};
use crate::tokens;

/// What it says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Neutral,
    Accent,
    Good,
    /// Something stopped, or is wrong.
    Stop,
    /// To be looked at.
    Warn,
    /// On the whole accent: the one in use, over a picture.
    Solid,
    /// Over a picture, whatever it is.
    OnPicture,
}

/// Its plate and its ink.
fn look(kind: Kind, p: &Palette) -> (Color, Color) {
    let c = &p.control;
    match kind {
        Kind::Neutral => (c.fill, p.fg),
        Kind::Accent => (c.chosen, p.on_still(p.accent, c.chosen)),
        Kind::Good => (c.success_soft, p.on_still(p.success, c.success_soft)),
        Kind::Stop => (c.danger_soft, p.on_still(p.danger, c.danger_soft)),
        Kind::Warn => (c.fill, p.on_still(p.warn, c.fill)),
        Kind::Solid => (p.accent, c.on_accent),
        Kind::OnPicture => (p.picture.plate, p.picture.ink),
    }
}

pub fn label<'a, M: 'a>(text: impl Into<Cow<'a, str>>, kind: Kind, palette: Palette) -> Label<'a, M> {
    Label { text: text.into(), icon: None, kind, solid: false, strong: false, mono: false, large: false, palette }
}

/// See [`label`].
#[allow(missing_debug_implementations)]
pub struct Label<'a, M> {
    text: Cow<'a, str>,
    icon: Option<Element<'a, M>>,
    kind: Kind,
    solid: bool,
    strong: bool,
    mono: bool,
    large: bool,
    palette: Palette,
}

impl<'a, M: 'a> Label<'a, M> {
    /// Before its word.
    #[must_use]
    pub fn icon(mut self, icon: impl Into<Element<'a, M>>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Nothing shows through: over a window's picture.
    #[must_use]
    pub fn solid(mut self) -> Self {
        self.solid = true;
        self
    }

    /// Its word heavier.
    #[must_use]
    pub fn strong(mut self) -> Self {
        self.strong = true;
        self
    }

    /// A name typed by hand, as a connector's.
    #[must_use]
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    /// As tall as the controls beside it, its word heavier.
    #[must_use]
    pub fn large(mut self) -> Self {
        self.large = true;
        self
    }

    pub fn view(self) -> Element<'a, M> {
        let (t, p) = (&tokens::now().label, self.palette);
        let (plate, ink) = look(self.kind, &p);
        // The large one's is the text's.
        let ink = if self.large && self.kind == Kind::Accent { p.fg } else { ink };
        let plate = if self.solid { atop(plate, p.sheet.solid) } else { plate };
        let strong = self.strong || self.large || matches!(self.kind, Kind::Solid | Kind::OnPicture);
        let word = if self.mono { text::mono(self.text, Style::Footnote) } else { text::styled(self.text, Style::Footnote, strong) };
        let word = word
            .size(Pixels(text::px(if self.large { t.large_text } else { t.text })))
            .line_height(LineHeight::Absolute(Pixels(text::px(t.line))))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(ink));
        let row = widget::row::with_capacity(2).spacing(t.gap).align_y(Alignment::Center).push_maybe(self.icon).push(word);
        let plated = if self.large { container(row).padding([0.0, t.pad[1]]).center_y(t.large_h) } else { container(row).padding(t.pad) };
        plated
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(plate)),
                border: Border { radius: t.radius.into(), ..Default::default() },
                text_color: Some(ink),
                icon_color: Some(ink),
                ..Default::default()
            })))
            .into()
    }
}

impl<'a, M: 'a> From<Label<'a, M>> for Element<'a, M> {
    fn from(l: Label<'a, M>) -> Self {
        l.view()
    }
}
