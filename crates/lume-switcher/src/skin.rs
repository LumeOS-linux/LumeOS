//! How the card's pieces look: their corners, their letters, and the colours
//! of a window's tile, of the labels and of the small round buttons. The one
//! place of this crate that knows there are two looks ([`Skin::of`]): the
//! views only ask it. Today's goes away with `hoje`.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::core::text::LineHeight;
use cosmic::iced::{Background, Color, Font, Pixels, Shadow, Vector};
use cosmic::widget::{container, text};
use lume_ui::palette::{self, Palette};
use lume_ui::shell::key;
use lume_ui::shell::label::{Kind, label};
use lume_ui::text::Style;
use lume_ui::tokens::{self, Set};

/// The letters of one piece of text, at the scale 1 of Text size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Letter {
    size: f32,
    /// Its line's height (today's leave it to the font).
    line: Option<f32>,
    /// None: the interface's.
    font: Option<Font>,
}

impl Letter {
    fn today(size: f32, font: Option<Font>) -> Letter {
        Letter { size, line: None, font }
    }

    fn style(set: &Set, style: Style, strong: bool) -> Letter {
        let t = style.token(set);
        Letter { size: t.size, line: Some(t.line), font: Some(if strong { style.font_emphasized() } else { style.font() }) }
    }

    /// `s` in these letters and this ink.
    pub fn say<'a>(self, s: impl Into<Cow<'a, str>> + 'a, ink: Color) -> lume_ui::text::Text<'a> {
        let t = text(s).size(Pixels(lume_ui::text::px(self.size))).class(cosmic::style::Text::Color(ink));
        let t = match self.font {
            Some(font) => t.font(font),
            None => t,
        };
        match self.line {
            Some(line) => t.line_height(LineHeight::Absolute(Pixels(lume_ui::text::px(line).round()))),
            None => t,
        }
    }
}

/// Every text of the card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Letters {
    pub tag: Letter,
    pub scope: Letter,
    pub count: Letter,
    pub hint: Letter,
    pub hint_strong: Letter,
    /// The footer's only line, with no window.
    pub nothing: Letter,
    pub empty: Letter,
    pub key: Letter,
    /// A window's app and title under its picture.
    pub app: Letter,
    pub title: Letter,
    /// The same in a list's row, and in the one chosen.
    pub row_app: Letter,
    pub row_chosen: Letter,
    /// The large ones: beside the preview, and the strip's middle window.
    pub preview_app: Letter,
    pub preview_title: Letter,
    pub hero_app: Letter,
    pub hero_title: Letter,
    pub near: Letter,
    pub far: Letter,
    /// Under the icons.
    pub caption: Letter,
    pub caption_title: Letter,
    pub chip: Letter,
    pub chip_over: Letter,
    pub badge: Letter,
    pub showing: Letter,
}

/// The corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Corners {
    pub card: f32,
    pub tile: f32,
    pub thumb: f32,
    pub icon: f32,
    pub row: f32,
    pub preview: f32,
    /// The strip's windows, from the middle one out, and their pictures.
    pub strip: [f32; 3],
    pub strip_thumb: [f32; 3],
}

/// A plate: its fill, its line and what it casts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub fill: Option<Background>,
    pub line: Color,
    pub line_w: f32,
    pub shadow: Shadow,
}

impl Face {
    fn plain(fill: Color, line: Color, line_w: f32) -> Face {
        Face { fill: (fill.a > 0.0).then_some(Background::Color(fill)), line, line_w, shadow: Shadow::default() }
    }

    pub fn style(self, radius: f32) -> cosmic::widget::container::Style {
        cosmic::widget::container::Style {
            background: self.fill,
            border: cosmic::iced::Border { radius: radius.into(), width: self.line_w, color: self.line },
            shadow: self.shadow,
            ..Default::default()
        }
    }

    pub fn class<'a>(self, radius: f32) -> cosmic::style::Container<'a> {
        cosmic::style::Container::Custom(Box::new(move |_| self.style(radius)))
    }
}

/// A label's plate, its corners and its insets.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Chip {
    face: Face,
    radius: f32,
    pad: [f32; 2],
}

impl Chip {
    fn around<'a, M: 'a>(self, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
        container(content).padding(self.pad).class(self.face.class(self.radius)).into()
    }
}

/// What a label over a picture says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over {
    /// The workspace.
    Place,
    /// «min», where the window is; and «Minimized», in full.
    Min(At),
    Minimized,
    /// How many windows.
    Count,
}

/// Where a window's plate is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    Grid,
    Icons,
    List,
    /// How far from the middle of the strip.
    Strip(usize),
}

/// Where a quick action's button is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spot {
    Picture,
    Icon,
    Row,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Skin {
    look: Palette,
    drawn: bool,
    pub letters: Letters,
    pub corners: Corners,
    /// The strip's far windows are faded whole, or only what is in them.
    pub fades_plate: bool,
}

/// An ink at an opacity.
fn at(a: f32, c: Color) -> Color {
    Color { a, ..c }
}

impl Skin {
    pub fn of(look: &Palette) -> Skin {
        Skin::with(tokens::now(), look)
    }

    pub fn with(set: &Set, look: &Palette) -> Skin {
        if set.nevoa() { Skin::nevoa(set, look) } else { Skin::today(look) }
    }

    fn nevoa(set: &Set, look: &Palette) -> Skin {
        let l = |style, strong| Letter::style(set, style, strong);
        let (name, title) = (l(Style::Callout, true), l(Style::Subheadline, false));
        let (large, label) = (l(Style::Headline, false), l(Style::Footnote, true));
        let (tile, control) = (set.sheet.card_radius, set.control.radius);
        Skin {
            look: look.on_sheet(),
            drawn: true,
            letters: Letters {
                tag: l(Style::Subheadline, true),
                scope: large,
                count: l(Style::Callout, false),
                hint: title,
                hint_strong: l(Style::Subheadline, true),
                nothing: title,
                empty: l(Style::Body, false),
                key: title,
                app: name,
                title,
                row_app: name,
                row_chosen: name,
                preview_app: large,
                preview_title: title,
                hero_app: large,
                hero_title: title,
                near: l(Style::Subheadline, true),
                far: label,
                caption: l(Style::Title3, true),
                caption_title: l(Style::Callout, false),
                chip: label,
                chip_over: label,
                badge: label,
                showing: l(Style::Footnote, false),
            },
            corners: Corners {
                card: set.sheet.radius,
                tile,
                thumb: control,
                icon: set.menu.card_radius,
                row: control,
                preview: control,
                strip: [tile; 3],
                strip_thumb: [control; 3],
            },
            fades_plate: false,
        }
    }

    fn today(look: &Palette) -> Skin {
        let (plain, semibold) = (None, Some(cosmic::font::semibold()));
        let l = Letter::today;
        let (small, title) = (l(11.0, plain), l(11.5, plain));
        Skin {
            look: *look,
            drawn: false,
            letters: Letters {
                tag: l(11.0, semibold),
                scope: l(13.0, semibold),
                count: l(12.0, plain),
                hint: small,
                hint_strong: l(11.0, semibold),
                nothing: title,
                empty: l(13.0, plain),
                key: l(10.0, semibold),
                app: l(12.5, semibold),
                title: small,
                row_app: l(12.5, plain),
                row_chosen: l(12.5, semibold),
                preview_app: l(14.0, semibold),
                preview_title: title,
                hero_app: l(13.5, semibold),
                hero_title: title,
                near: l(11.5, semibold),
                far: l(10.5, semibold),
                caption: l(14.5, semibold),
                caption_title: l(12.0, plain),
                chip: l(10.5, semibold),
                chip_over: l(10.0, semibold),
                badge: l(10.5, Some(cosmic::font::bold())),
                showing: l(10.5, plain),
            },
            corners: Corners {
                card: crate::geo::CARD_RADIUS,
                tile: crate::geo::TAHOE_CARD_RADIUS,
                thumb: crate::geo::TAHOE_THUMB_RADIUS,
                icon: 20.0,
                row: 11.0,
                preview: 14.0,
                strip: [18.0, 14.0, 12.0],
                strip_thumb: [13.0, 9.0, 8.0],
            },
            fades_plate: true,
        }
    }

    /// On the popups' material a window's tile is a bubble of the glass, with
    /// its light at the edge: today's only.
    pub fn bubbles(&self) -> bool {
        !self.drawn
    }

    /// The secondary ink on a window's tile: one for all of them, that reads on
    /// the chosen one under the pointer, so it stays as the choice goes by.
    pub fn subtle(&self) -> Color {
        self.look.subtle_on(self.look.control.row_on_hover)
    }

    /// The outline of the strip's window in the middle goes around it, not
    /// inside its edge.
    pub fn outlined(&self) -> bool {
        self.drawn
    }

    /// The new look's card, whole.
    pub fn sheet<'a, M: 'a>(&self, width: f32, content: Element<'a, M>) -> Element<'a, M> {
        lume_ui::shell::sheet::sheet(self.look, |_| container(content).width(width).clip(true)).width(width).view()
    }

    /// The colour of the outline of the chosen window: the accent, or as near
    /// to it as is seen on the card, whatever the user picked. Today's is the
    /// accent as it is.
    fn outline(&self) -> Color {
        self.look.on_row(self.look.accent, palette::SEEN)
    }

    /// The selection ring; today's glows.
    pub fn ring(&self) -> Face {
        let ring = Face::plain(Color::TRANSPARENT, self.outline(), crate::geo::RING_W);
        if self.drawn {
            return ring;
        }
        Face { shadow: Shadow { color: at(0.24, self.look.accent), offset: Vector::new(0.0, 4.0), blur_radius: 14.0 }, ..ring }
    }

    /// A hairline of today's: the ink of the theme, this opaque.
    fn hair(&self, a: f32) -> Color {
        at(a, if self.look.dark { Color::WHITE } else { Color::BLACK })
    }

    /// The plate of a window: the chosen one, the one under the pointer, or
    /// any other.
    pub fn tile(&self, place: At, chosen: bool, hovered: bool, fade: f32) -> Face {
        let p = &self.look;
        if self.drawn {
            // On the grid and on the strip the outline is the ring's, out of
            // the tile's edge; the others there have the line of a card.
            let bare = matches!(place, At::Icons | At::List);
            let line = match (bare, chosen) {
                (true, true) => (self.outline(), crate::geo::RING_W),
                (false, false) => (p.sheet.line, 1.0),
                _ => (Color::TRANSPARENT, 0.0),
            };
            let fill = match (chosen, hovered) {
                (true, true) => p.control.row_on_hover,
                (true, false) => p.control.row_on,
                (false, true) => p.control.fill,
                (false, false) => Color::TRANSPARENT,
            };
            return Face::plain(fill, line.0, line.1);
        }
        match place {
            At::Grid if chosen => Face::plain(palette::over(p.plate, p.accent_soft, 0.72), p.accent_outline, 1.0),
            At::Grid => Face::plain(if hovered { p.plate_hover } else { p.plate }, self.hair(0.08), 1.0),
            At::Icons if chosen => Face::plain(p.accent_soft, p.accent, 2.0),
            At::Icons if hovered => Face::plain(p.plate_hover, p.accent_outline, 1.0),
            At::List if chosen => Face::plain(p.accent_soft, p.accent, 1.5),
            At::List if hovered => Face::plain(p.plate_hover, Color::TRANSPARENT, 0.0),
            At::Icons | At::List => Face::plain(Color::TRANSPARENT, Color::TRANSPARENT, 0.0),
            At::Strip(0) => Face {
                shadow: Shadow { color: at(0.30, p.accent), offset: Vector::new(0.0, 8.0), blur_radius: 22.0 },
                ..Face::plain(palette::over(p.plate, p.accent_soft, 0.55), p.accent, 2.0)
            },
            At::Strip(_) if hovered => Face::plain(p.plate_hover, p.accent_outline, 1.0),
            At::Strip(_) => Face::plain(at(p.plate.a * fade, p.plate), self.hair(0.08 * fade), 1.0),
        }
    }

    /// The box under a picture.
    pub fn picture(&self) -> Color {
        if self.drawn { self.look.control.fill } else { palette::over(self.look.card.bg, self.look.button, 0.85) }
    }

    /// The line around the picture itself: today's has none. Around a `faint`
    /// one (the strip's far ends) it is twice as strong: there it is all that
    /// is left of a window of the card's own colour.
    pub fn picture_line(&self, faint: bool) -> Color {
        let line = if self.drawn { self.look.control.line } else { Color::TRANSPARENT };
        if faint { Color { a: (line.a * 2.0).min(1.0), ..line } } else { line }
    }

    /// The line around the list's preview.
    pub fn preview_line(&self) -> Color {
        if self.drawn { Color::TRANSPARENT } else { self.hair(0.11) }
    }

    /// A label over a picture or beside a name.
    pub fn over<'a, M: 'a>(&self, what: Over, say: impl Into<Cow<'a, str>> + 'a) -> Element<'a, M> {
        let p = &self.look;
        if self.drawn {
            let kind = match what {
                Over::Place => Kind::Neutral,
                Over::Min(_) | Over::Minimized => Kind::Warn,
                Over::Count => Kind::Solid,
            };
            return label(say, kind, *p).solid().strong().view();
        }
        let (fill, ink) = match what {
            Over::Place => (Color::from_rgba(0.07, 0.08, 0.11, 0.72), at(0.94, Color::WHITE)),
            Over::Min(_) | Over::Minimized => (self.min(what), Color::WHITE),
            Over::Count => (p.accent, p.fg_on_accent),
        };
        Chip { face: Face::plain(fill, Color::TRANSPARENT, 0.0), radius: 6.0, pad: [2.0, 6.0] }
            .around(self.letters.chip_over.say(say, ink))
    }

    /// Today's amber.
    fn min(&self, what: Over) -> Color {
        let opacity = match what {
            Over::Min(At::Icons) => 0.85,
            Over::Min(At::List) => 0.78,
            Over::Minimized => 0.80,
            _ => 0.82,
        };
        Color::from_rgba(0.75, 0.52, 0.12, opacity)
    }

    /// The ink on the accent.
    pub fn on_accent(&self) -> Color {
        if self.drawn { self.look.control.on_accent } else { self.look.fg_on_accent }
    }

    /// A quiet label, with a symbol before its word or none.
    pub fn chip<'a, M: 'a>(&self, symbol: Option<&'static str>, say: String) -> Element<'a, M> {
        let p = &self.look;
        if self.drawn {
            let l = label(say, Kind::Neutral, *p).strong();
            return match symbol {
                Some(name) => l.icon(crate::view::icon(name, 11.0, p.fg)).view(),
                None => l.view(),
            };
        }
        let word = self.letters.chip.say(say, p.fg_subtle);
        let chip = Chip { face: Face::plain(p.plate, self.hair(0.10), 1.0), radius: 7.0, pad: [2.5, 7.0] };
        match symbol {
            Some(name) => chip.around(
                cosmic::widget::row::with_children(vec![crate::view::icon(name, 11.0, p.fg_subtle), word.into()])
                    .spacing(5)
                    .align_y(cosmic::iced::Alignment::Center),
            ),
            None => chip.around(word),
        }
    }

    /// The header's: the keys that opened it.
    pub fn tag<'a, M: 'a>(&self, say: &'static str) -> Element<'a, M> {
        let p = &self.look;
        if self.drawn {
            return label(say, Kind::Accent, *p).strong().view();
        }
        Chip { face: Face::plain(p.accent_soft, p.accent_outline, 1.0), radius: 8.0, pad: [3.0, 8.0] }
            .around(self.letters.tag.say(say, p.accent))
    }

    /// The count on an icon, and how high it is.
    pub fn badge(&self) -> (Face, f32) {
        let p = &self.look;
        if self.drawn {
            return (Face::plain(p.accent, Color::TRANSPARENT, 0.0), 16.0);
        }
        (Face::plain(p.accent, p.card.bg, 1.5), 20.0)
    }

    /// A key in the footer.
    pub fn key<'a, M: 'a>(&self, name: &'static str) -> Element<'a, M> {
        let p = &self.look;
        if self.drawn {
            return key::small(name, *p);
        }
        Chip { face: Face::plain(p.plate, self.hair(0.14), 1.0), radius: 5.0, pad: [2.0, 6.0] }.around(self.letters.key.say(name, p.fg))
    }

    /// The quick actions' buttons are of one size, or of one for each place.
    pub fn action_size(&self, spot: Spot) -> f32 {
        match spot {
            _ if self.drawn => 24.0,
            Spot::Picture => 24.0,
            Spot::Icon => 20.0,
            Spot::Row => 22.0,
        }
    }

    /// A quick action's button, and the ink of its symbol.
    pub fn action(&self, closes: bool, hot: bool) -> (Face, Color) {
        let p = &self.look;
        let lit = if closes { p.danger } else { p.accent };
        if self.drawn {
            let solid = p.sheet.solid;
            return match (hot, closes) {
                (true, true) => (Face::plain(p.danger, Color::TRANSPARENT, 0.0), solid),
                (true, false) => (Face::plain(p.accent, Color::TRANSPARENT, 0.0), p.control.on_accent),
                _ => (Face::plain(solid, p.control.line, 1.0), p.fg),
            };
        }
        if hot {
            return (Face::plain(lit, lit, 1.0), p.fg_on_accent);
        }
        let (rest, line) = if p.dark {
            (Color::from_rgba(0.11, 0.12, 0.16, 0.82), at(0.14, Color::WHITE))
        } else {
            (Color::from_rgba(0.98, 0.98, 1.0, 0.88), at(0.35, Color::WHITE))
        };
        (Face::plain(rest, line, 1.0), p.fg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_ui::palette::Place;

    fn skins(visual: &str) -> [Skin; 2] {
        let set = tokens::now();
        [true, false].map(|dark| {
            let look = Palette::new(dark, Color::from_rgb8(0x3B, 0x82, 0xF6), 1.0);
            if visual == "nevoa" { Skin::nevoa(set, &look) } else { Skin::today(&look) }
        })
    }

    #[test]
    fn today_a_tile_is_as_it_was() {
        for s in skins("hoje") {
            let p = s.look;
            let hair = |a: f32| if p.dark { Color::from_rgba(1.0, 1.0, 1.0, a) } else { Color::from_rgba(0.0, 0.0, 0.0, a) };
            assert_eq!(s.tile(At::Grid, false, false, 1.0), Face::plain(p.plate, hair(0.08), 1.0));
            assert_eq!(s.tile(At::Grid, true, true, 1.0).line, p.accent_outline);
            assert_eq!(s.tile(At::Icons, false, false, 1.0).fill, None);
            assert_eq!((s.tile(At::List, true, false, 1.0).line_w, s.tile(At::Strip(0), true, false, 1.0).line_w), (1.5, 2.0));
            assert_eq!(s.min(Over::Min(At::List)), Color::from_rgba(0.75, 0.52, 0.12, 0.78));
            assert_eq!(s.action(true, true), (Face::plain(p.danger, p.danger, 1.0), p.fg_on_accent));
            assert!(s.bubbles());
            assert_eq!((s.picture_line(false), s.picture_line(true)), (Color::TRANSPARENT, Color::TRANSPARENT));
        }
    }

    #[test]
    fn drawn_a_picture_has_the_line_of_a_control() {
        for s in skins("nevoa") {
            let line = s.look.control.line;
            assert_eq!(s.picture_line(false), line);
            assert_eq!(s.picture_line(true), Color { a: (line.a * 2.0).min(1.0), ..line });
        }
    }

    #[test]
    fn the_chosen_ones_outline_is_seen_whatever_the_accent() {
        let set = tokens::now();
        for (dark, rgb) in [true, false].into_iter().flat_map(|d| [0x101010, 0x006ECE, 0xFFD60A, 0xFFFFFF_u32].map(|c| (d, c))) {
            let accent = Color::from_rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
            let look = Palette::new(dark, accent, 1.0);
            let s = Skin::with(set, &look);
            let lines = [s.ring().line, s.tile(At::Icons, true, false, 1.0).line, s.tile(At::List, true, false, 1.0).line];
            if !set.nevoa() {
                assert_eq!(lines, [accent; 3]);
                continue;
            }
            for line in lines {
                let has = palette::contrast(line, look.sheet.solid);
                assert!(has >= palette::SEEN, "{rgb:06X}, dark {dark}: {has:.2}");
            }
            // One that is seen already stays as it was picked.
            assert!(rgb != 0x006ECE || dark || lines == [accent; 3]);
        }
    }

    /// On the popups' glass too, with white and with black behind it, and
    /// what of it there was before (`--nocapture`).
    #[test]
    fn the_chosen_ones_outline_is_seen_on_glass() {
        let set = tokens::now();
        if !set.nevoa() {
            return;
        }
        for (dark, opacity) in [true, false].into_iter().flat_map(|d| [0.92, 0.86, 0.7_f32].map(|o| (d, o))) {
            for rgb in [0x101010, 0x3E86BE, 0x006ECE, 0xFFD60A, 0xF4F4F4_u32] {
                let accent = Color::from_rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
                let base = Palette::new(dark, accent, 1.0).with_popup_material(Some(opacity));
                let s = Skin::with(set, &base.popup_look(base.popup_tone()));
                assert_eq!(s.look.place, Place::Sheet);
                let line = s.ring().line;
                assert_eq!([At::Icons, At::List].map(|at| s.tile(at, true, false, 1.0).line), [line; 2]);
                let bg = s.look.card.bg;
                let [white, black] = [Color::WHITE, Color::BLACK].map(|behind| palette::over(behind, bg, bg.a));
                let on = |c| [white, black].map(|sheet| palette::contrast(c, sheet));
                let ([was_w, was_b], [now_w, now_b]) = (on(accent), on(line));
                let [r, g, b, _] = line.into_rgba8();
                println!(
                    "outline {rgb:06X} -> {r:02X}{g:02X}{b:02X}, dark {dark}, {opacity}: over white {was_w:.2} -> {now_w:.2}, over black {was_b:.2} -> {now_b:.2}"
                );
                // Clearer than that, lume-comp holds the worst end itself.
                let (worst, other) = if dark { (now_w, now_b) } else { (now_b, now_w) };
                assert!(other >= palette::SEEN && (opacity < 0.9 || worst >= palette::SEEN), "{rgb:06X}, dark {dark}, {opacity}");
            }
        }
    }

    /// The title of a window, on glass with the worst behind it.
    #[test]
    fn a_windows_title_reads_on_the_chosen_ones_grey() {
        let set = tokens::now();
        if !set.nevoa() {
            for s in skins("hoje") {
                assert_eq!(s.subtle(), s.look.fg_subtle);
            }
            return;
        }
        for (dark, opacity) in [true, false].into_iter().flat_map(|d| [0.86, 0.92_f32].map(|o| (d, o))) {
            let base = Palette::new(dark, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0).with_popup_material(Some(opacity));
            let s = Skin::with(set, &base.popup_look(base.popup_tone()));
            for at in [At::Grid, At::List, At::Strip(0)] {
                for (chosen, hovered) in [(true, true), (true, false), (false, true), (false, false)] {
                    let Background::Color(plate) = s.tile(at, chosen, hovered, 1.0).fill.unwrap_or(Color::TRANSPARENT.into()) else { unreachable!() };
                    let bg = s.look.card.bg;
                    for behind in [Color::WHITE, Color::BLACK] {
                        let ground = palette::atop(plate, palette::over(behind, bg, bg.a));
                        let has = palette::contrast(s.subtle(), ground);
                        assert!(has >= 4.5, "{at:?}, chosen {chosen}, pointer {hovered}, dark {dark}, {opacity}: {has:.2}");
                    }
                }
            }
        }
    }

    #[test]
    fn drawn_nothing_glows_and_the_chosen_one_is_told_from_the_one_under_the_pointer() {
        // Its colours are only in a build of its own (LUME_VISUAL).
        if !tokens::now().nevoa() {
            return;
        }
        for s in skins("nevoa") {
            assert_eq!(s.ring().shadow, Shadow::default());
            assert!(!s.bubbles());
            for place in [At::Grid, At::Icons, At::List, At::Strip(0), At::Strip(1)] {
                let [chosen, both, over, rest] =
                    [(true, false), (true, true), (false, true), (false, false)].map(|(c, h)| s.tile(place, c, h, 1.0));
                let fills = [chosen, both, over, rest].map(|f| f.fill);
                assert!((0..4).all(|i| (0..i).all(|j| fills[i] != fills[j])), "{place:?}: {fills:?}");
                // Flat: no shadow, and a grey, whatever the accent.
                assert!([chosen, both, over, rest].iter().all(|f| f.shadow == Shadow::default()), "{place:?}");
                let c = &s.look.control;
                assert_eq!(chosen.fill, Face::plain(c.row_on, Color::TRANSPARENT, 0.0).fill);
            }
        }
    }
}
