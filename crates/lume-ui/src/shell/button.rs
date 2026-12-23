//! The button, one for every program: a label, an icon or both, at one of
//! four sizes, and in what it means ([`Kind`]). Its colours are the
//! palette's `control`, its measures `[control]`; no program gives it one.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::gradient::Linear;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Background, Color, Gradient, Length, Pixels, Radians, Shadow};
use cosmic::widget::{self, icon};
use lume_tokens::Set;

use crate::palette::{Palette, Place, shadow};
use crate::relief::Relief;
use crate::shell::fit::Line;
use crate::shell::focus;
use crate::shell::lift::Lift;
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
    /// As tall as a row's, with less room: several in a narrow place.
    Tight,
    /// A round one with an icon, inside a field.
    Inset,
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
            Size::Tight => (t.height, t.pad_x_tight, t.text_tight, t.radius),
            Size::Inset => (t.height_inset, 0.0, t.text_small, t.radius_inset),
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
    /// The icon's, which keeps the kind's colour where its label may not.
    pub icon: Color,
    pub raised: bool,
    /// Inside its edge.
    pub line: Color,
}

impl Look {
    pub fn new(kind: Kind, p: &Palette) -> Look {
        let c = &p.control;
        // A soft plate takes the veil under the pointer; pressed it is back at
        // rest, as the raised ones: a second veil would cost its label 4.5:1.
        let soft = |plate: Color, icon: Color| Look {
            rest: [plate; 2],
            hover: [crate::palette::atop(c.fill, plate); 2],
            pressed: [plate; 2],
            ink: p.on_soft(icon, plate),
            icon: p.on_soft_icon(icon, plate),
            raised: false,
            line: Color::TRANSPARENT,
        };
        let raised = |rest: [Color; 2], hover: Color, pressed: Color, ink: Color| Look {
            rest,
            hover: [hover; 2],
            pressed: [pressed; 2],
            ink,
            icon: ink,
            raised: true,
            line: Color::TRANSPARENT,
        };
        match kind {
            Kind::Neutral => raised([c.top, c.base], c.hover, c.pressed, p.fg),
            Kind::Primary => raised([c.accent_top, p.accent], c.accent_hover, c.accent_pressed, c.on_accent),
            Kind::Chosen => Look { line: c.chosen_line, ..soft(c.chosen, p.accent) },
            Kind::Danger => raised([c.danger_solid; 2], c.danger_hover, c.danger_pressed, c.on_danger_solid),
            Kind::Stop => soft(c.danger_soft, p.danger),
            Kind::Good => soft(c.success_soft, p.success),
        }
    }

    /// The same when it is off: whole, at the token's share of its opacity.
    fn off(self, set: &Set, p: &Palette) -> Look {
        let share = set.control.disabled;
        let faded = |c: Color| Color { a: c.a * share, ..c };
        let rest = self.rest.map(faded);
        // Of lines it has only that of [`around_off`].
        let ink = p.off(self.ink, share);
        Look { rest, hover: rest, pressed: rest, ink, icon: p.off(self.icon, share), raised: false, line: Color::TRANSPARENT }
    }
}

/// What is around a button that is off: a hairline on a page or in a dialog,
/// nothing on glass.
pub fn around_off(set: &Set, p: &Palette) -> Relief {
    let line = p.control.off_line;
    let wire = if p.glass.is_some() { Color::TRANSPARENT } else { Color { a: line.a * set.control.disabled, ..line } };
    Relief { wire, shadows: Default::default(), ..lifted(set, p) }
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

/// The outline of what has the keyboard's focus in `hoje`, a gap out of its
/// edge; the other set's is [`focus::ring`]'s.
pub(crate) fn ring(s: &mut widget::button::Style, set: &Set, p: &Palette) {
    if p.nevoa {
        return;
    }
    // The border, unseen, is the gap.
    s.border_width = set.control.focus_gap;
    s.border_color = Color::TRANSPARENT;
    s.outline_width = set.control.focus_w;
    s.outline_color = p.edge_accent();
}

/// A raised control's plate, from `top` to `base`, with its shadows.
pub fn raised(set: &Set, p: &Palette, [top, base]: [Color; 2]) -> Relief {
    Relief { fill: [top, crate::palette::mix(top, base, 0.5), base], ..lifted(set, p) }
}

/// A button that says `label`.
pub fn button<'a, M: Clone + 'static>(label: impl Into<Cow<'a, str>>, palette: Palette) -> Button<'a, M> {
    Button { label: Some(label.into()), name: None, tip: false, icon: None, kind: Kind::Neutral, size: Size::Normal, width: Length::Shrink, strong: false, trailing: None, key: None, lit: false, focused: false, id: None, on_press: None, palette }
}

/// One with an icon alone, square unless [`Button::width`] says. `name` is
/// what it does, for who hears the screen and in the tip under the pointer.
pub fn icon_button<'a, M: Clone + 'static>(icon: icon::Handle, name: impl Into<Cow<'a, str>>, palette: Palette) -> Button<'a, M> {
    Button { label: None, name: Some(name.into()), tip: true, icon: Some(icon), kind: Kind::Neutral, size: Size::Normal, width: Length::Shrink, strong: false, trailing: None, key: None, lit: false, focused: false, id: None, on_press: None, palette }
}

/// See [`button`]. Without a message to send it is off.
#[allow(missing_debug_implementations)]
pub struct Button<'a, M> {
    label: Option<Cow<'a, str>>,
    name: Option<Cow<'a, str>>,
    tip: bool,
    icon: Option<icon::Handle>,
    kind: Kind,
    size: Size,
    width: Length,
    strong: bool,
    trailing: Option<icon::Handle>,
    key: Option<Cow<'a, str>>,
    lit: bool,
    focused: bool,
    id: Option<widget::Id>,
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

    /// Its label heavier than the others', as a large one's always is.
    #[must_use]
    pub fn strong(mut self) -> Self {
        self.strong = true;
        self
    }

    /// An icon after the label: the arrows of what opens a list.
    #[must_use]
    pub fn trailing(mut self, icon: icon::Handle) -> Self {
        self.trailing = Some(icon);
        self
    }

    /// The keys that do the same, after the label.
    #[must_use]
    pub fn key(mut self, key: impl Into<Cow<'a, str>>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// No tip under the pointer: its name is written by it, or there is no
    /// room for one.
    #[must_use]
    pub fn no_tip(mut self) -> Self {
        self.tip = false;
        self
    }

    /// The keyboard is on it, where the program moves it itself.
    #[must_use]
    pub fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// To give it the keyboard, with `widget::button::focus`.
    #[must_use]
    pub fn id(mut self, id: widget::Id) -> Self {
        self.id = Some(id);
        self
    }

    /// Held as pressed: the menu it opens is open.
    #[must_use]
    pub fn lit(mut self, lit: bool) -> Self {
        self.lit = lit;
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
        let look = Look::new(self.kind, &p);
        let look = if on { look } else { look.off(set, &p) };
        // Held, it is not raised.
        let look = if on && self.lit { Look { rest: look.pressed, hover: look.pressed, raised: false, ..look } } else { look };
        let ink = look.ink;
        let square = self.label.is_none();
        // One with an icon alone is square until it is told how wide it is.
        let wide = if self.width == Length::Shrink { Length::Fixed(m.height) } else { self.width };
        // A label with no room ends in an ellipsis, and what is after it stays.
        let mut content = Line::new(t.gap);
        let glyph = text::px(match self.size {
            Size::Inset => t.icon_inset,
            Size::Large if square => t.icon_large,
            _ => t.icon,
        }).round() as u16;
        if let Some(icon) = self.icon {
            content = content.push(widget::icon::icon(icon).size(glyph));
        }
        if let Some(label) = self.label {
            let strong = self.strong || self.size == Size::Large;
            let label = text::styled(label, Style::Control, strong)
                .size(Pixels(text::px(m.text)))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(ink));
            content = if p.nevoa { content.word(label.ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))) } else { content.push(label) };
        }
        if let Some(icon) = self.trailing {
            content = content.push(widget::icon::icon(icon).size(glyph));
        }
        if let Some(key) = self.key {
            // On the dark glass only the whole ink reads on a control.
            let faint = p.place == Place::Solid || !p.dark;
            let ink = if on && faint && self.kind == Kind::Neutral { p.fg_subtle } else { ink };
            content = content.push(text::text(key, Style::Callout).wrapping(Wrapping::None).class(cosmic::style::Text::Color(ink)));
        }
        let content = widget::container(content).center_y(m.height).padding([0.0, if square { 0.0 } else { m.pad_x }]);
        let content = if square { content.center_x(wide) } else { content.center_x(self.width) };
        let marked = self.focused;
        let style = move |plate_of: [Color; 2], focused: bool| {
            let focused = focused || marked;
            let mut s = widget::button::Style::new();
            s.background = Some(plate(plate_of));
            s.border_radius = m.radius.into();
            s.text_color = Some(ink);
            s.icon_color = Some(look.icon);
            if focused {
                ring(&mut s, set, &p);
            } else if look.line.a > 0.0 {
                s.border_width = 1.0;
                s.border_color = look.line;
            }
            s
        };
        let button = widget::button::custom(content)
            .padding(0)
            .width(if square { wide } else { self.width })
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |focused, _| style(look.rest, focused)),
                disabled: Box::new(move |_| style(look.rest, false)),
                hovered: Box::new(move |focused, _| style(look.hover, focused)),
                pressed: Box::new(move |focused, _| style(look.pressed, focused)),
            })
            .on_press_maybe(self.on_press);
        let button = if let Some(id) = self.id { button.id(id) } else { button };
        let button = match &self.name {
            Some(name) => focus::called(button, name.clone()),
            None => button,
        };
        let around = match (on, look.raised) {
            (true, true) => lifted(set, &p),
            (true, false) => Relief { shadows: Default::default(), ..lifted(set, &p) },
            (false, _) => around_off(set, &p),
        };
        let button = focus::ring(Lift::new(button, around, m.radius), m.radius, &p).written_in(ink).marked(marked && on);
        match self.name {
            Some(name) if self.tip => focus::tip(button, name, p),
            _ => button.into(),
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
            assert_eq!(Look::new(Kind::Danger, &p), Look { ink: p.danger, icon: p.danger, ..l });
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

    /// The sheet of `p`, as clear as the drawing has it, over what it reads
    /// worst on: white under a dark one, black under a light one. (The floor
    /// and the ceiling of `[popup_glass]` are of the sheet and what is under
    /// it together, and at that opacity neither is reached.)
    fn glass(set: &Set, p: &Palette) -> Color {
        assert_eq!(p.card.bg.a, set.popup_glass.opacity);
        over(if p.dark { Color::WHITE } else { Color::BLACK }, p.card.bg, p.card.bg.a)
    }

    /// Every ink the widgets write with on glass, on what it is written on: at
    /// 4.5:1, a mark at 3:1. One that did already is as it was drawn, and one
    /// that did not is changed no more than it takes.
    #[test]
    fn in_nevoa_every_label_reads_on_a_sheet_and_on_a_card() {
        use crate::palette::Place;
        let set = set("nevoa");
        for dark in [true, false] {
            let p = Palette::of(&set, dark, accent(&set, dark), 1.0, true).with_popup_material(Some(set.popup_glass.opacity));
            let sheet = p.popup_look_of(&set, p.popup_tone()).on_sheet();
            assert_eq!(sheet.place, Place::Sheet);
            let glass = glass(&set, &sheet);
            let card = sheet.on_card();
            assert_eq!(card.place, Place::Card);
            for (p, ground) in [(sheet, glass), (card, over(glass, card.sheet.card, card.sheet.card.a))] {
                for kind in KINDS {
                    let l = Look::new(kind, &p);
                    for plate in [l.rest, l.hover, l.pressed].concat() {
                        let c = contrast(l.ink, over(ground, plate, plate.a));
                        assert!(c >= 4.5, "{kind:?} dark {dark} {:?}: {c:.2}", p.place);
                    }
                }
                for ink in [p.fg, p.fg_subtle, p.control.ink_3, p.accent_text()] {
                    let c = contrast(ink, ground);
                    assert!(c >= 4.5, "text dark {dark} {:?}: {c:.2}", p.place);
                }
                let c = &p.control;
                let least = |ink: Color, plate: Color, pointed: bool| {
                    let rest = over(ground, plate, plate.a);
                    let veiled = contrast(ink, over(rest, c.fill, c.fill.a));
                    contrast(ink, rest).min(if pointed { veiled } else { f64::INFINITY })
                };
                for (what, drawn, now, plate, pointed, want) in [
                    ("Stop", p.danger, p.on_soft(p.danger, c.danger_soft), c.danger_soft, true, 4.5),
                    ("Good", p.success, p.on_soft(p.success, c.success_soft), c.success_soft, true, 4.5),
                    ("Chosen", p.accent, p.on_soft(p.accent, c.chosen), c.chosen, true, 4.5),
                    ("a Stop label", p.danger, p.on_still(p.danger, c.danger_soft), c.danger_soft, false, 4.5),
                    ("a Good label", p.success, p.on_still(p.success, c.success_soft), c.success_soft, false, 4.5),
                    ("a Warn label", p.warn, p.on_still(p.warn, c.fill), c.fill, false, 4.5),
                    ("an Accent label", p.accent, p.on_still(p.accent, c.chosen), c.chosen, false, 4.5),
                    ("a field's hint", p.fg_subtle, p.subtle_on(c.fill), c.fill, false, 4.5),
                    ("a segment", p.fg_subtle, p.subtle_on(c.fill_2), c.fill_2, false, 4.5),
                    ("a row's detail", p.fg_subtle, p.subtle_on(p.card.row_pressed), p.card.row_pressed, false, 4.5),
                    ("a row's second line", p.fg_subtle, p.on_row(p.fg_subtle, 4.5), Color::TRANSPARENT, true, 4.5),
                    ("a row's red", p.danger, p.on_row(p.danger, 4.5), Color::TRANSPARENT, true, 4.5),
                    ("a row's green", p.success, p.on_row(p.success, 4.5), Color::TRANSPARENT, true, 4.5),
                    ("a row's amber", p.warn, p.on_row(p.warn, 4.5), Color::TRANSPARENT, true, 4.5),
                    ("a row's mark", p.accent, p.mark(), Color::TRANSPARENT, true, 3.0),
                    ("Stop's icon", p.danger, p.on_soft_icon(p.danger, c.danger_soft), c.danger_soft, true, 3.0),
                    ("Good's icon", p.success, p.on_soft_icon(p.success, c.success_soft), c.success_soft, true, 3.0),
                    ("Chosen's icon", p.accent, p.on_soft_icon(p.accent, c.chosen), c.chosen, true, 3.0),
                ] {
                    let (was, is) = (least(drawn, plate, pointed), least(now, plate, pointed));
                    if now != drawn {
                        println!("dark {dark} {:?}, {what}: {was:.2} {} -> {is:.2} {}", p.place, hex(drawn), hex(now));
                    }
                    assert!(is >= want, "dark {dark} {:?}, {what}: {is:.2}", p.place);
                    // What takes the whole ink on such a place does by the drawing.
                    assert!(was < want || now == drawn || now == p.fg, "dark {dark} {:?}, {what}: it read, {was:.2}", p.place);
                    assert!(now == p.fg || now == drawn || is <= want + 0.15 || what.ends_with("mark"), "dark {dark} {:?}, {what}: {is:.2}", p.place);
                }
            }
        }
    }

    /// In any accent, that of the user too: on a page and on a card, solid
    /// and over glass. The factory's is drawn as it is.
    #[test]
    fn in_nevoa_the_chosen_one_reads_in_the_accent_the_user_picked() {
        let set = set("nevoa");
        for dark in [true, false] {
            let picked = [0x006ECE, 0x3E86BE, 0xFFD60A, 0xFF7043, 0x222222, 0xF0F0F0, 0x808080];
            let picked = picked.map(|h: u32| Color::from_rgb8((h >> 16) as u8, (h >> 8) as u8, h as u8));
            for (i, accent) in [accent(&set, dark)].into_iter().chain(picked).enumerate() {
                let solid = Palette::of(&set, dark, accent, 1.0, false);
                let l = Look::new(Kind::Chosen, &solid);
                if i == 0 {
                    assert_eq!((l.ink, l.icon, solid.accent_text()), (accent, accent, accent), "the factory's, dark {dark}");
                    // The drawing's: 4.5 but on a dark card with the pointer
                    // on it, 4.15 as approved. No less than that.
                    let page = solid.sheet.solid;
                    let card = over(page, solid.sheet.card_solid, solid.sheet.card_solid.a);
                    for (ground, on_card) in [(page, false), (card, true)] {
                        for (plate, pointed) in [(l.rest[0], false), (l.hover[0], true)] {
                            let least = if dark && on_card && pointed { 4.1 } else { 4.5 };
                            let c = contrast(l.ink, over(ground, plate, plate.a));
                            assert!(c >= least, "the factory's, dark {dark}, card {on_card}, pointed {pointed}: {c:.2}");
                        }
                    }
                    continue;
                }
                assert_eq!(l.icon, l.ink, "an icon and its word are one");
                let page = solid.sheet.solid;
                let card = over(page, solid.sheet.card_solid, solid.sheet.card_solid.a);
                let sheet = solid.with_popup_material(Some(set.popup_glass.opacity)).popup_look_of(&set, solid.popup_tone()).on_sheet();
                let glass = glass(&set, &sheet);
                let on_glass = over(glass, sheet.sheet.card, sheet.sheet.card.a);
                for (p, ground) in [(solid, page), (solid, card), (sheet, glass), (sheet.on_card(), on_glass)] {
                    let l = Look::new(Kind::Chosen, &p);
                    for plate in [l.rest, l.hover, l.pressed].concat() {
                        let under = over(ground, plate, plate.a);
                        let (word, icon) = (contrast(l.ink, under), contrast(l.icon, under));
                        assert!(word >= 4.5 && icon >= 3.0, "{accent:?} dark {dark} {:?}: {word:.2}, {icon:.2}", p.place);
                    }
                    // The one check, on a row under the pointer and on a menu's lit.
                    if p.glass.is_some() {
                        let (mark, c) = (p.mark(), &p.control);
                        let lit = if p.place == crate::palette::Place::Sheet { [c.top, c.base] } else { [c.fill; 2] };
                        for plate in [Color::TRANSPARENT, c.fill].into_iter().chain(lit) {
                            let seen = contrast(mark, over(ground, plate, plate.a));
                            assert!(seen >= 3.0, "a mark, {accent:?} dark {dark} {:?}: {seen:.2}", p.place);
                        }
                    }
                }
                // The mark of a menu's line, lit too.
                for plate in [Color::TRANSPARENT, solid.control.top, solid.control.base] {
                    assert!(contrast(solid.accent_text(), over(page, plate, plate.a)) >= 4.5, "{accent:?} dark {dark}");
                }
            }
        }
    }

    fn grounds() -> [(bool, Color); 2] {
        [(true, Color::from_rgb8(0x1B, 0x1C, 0x20)), (false, Color::from_rgb8(0xF8, 0xF8, 0xF6))]
    }

    fn hex(c: Color) -> String {
        let [r, g, b, a] = c.into_rgba8();
        format!("{r:02X}{g:02X}{b:02X}/{:.2}", f32::from(a) / 255.0)
    }

    /// The values are written here by hand, from the approved drawing.
    #[test]
    fn in_nevoa_each_kind_is_the_drawing_s() {
        let set = set("nevoa");
        let want = [
            (Kind::Neutral, true, ["FFFFFF/0.15", "FFFFFF/0.10", "FFFFFF/0.19", "FFFFFF/0.10", "F4F4F2/1.00"]),
            (Kind::Neutral, false, ["FFFFFF/1.00", "F3F3F5/1.00", "FFFFFF/1.00", "F3F3F5/1.00", "1A1B1E/1.00"]),
            (Kind::Primary, true, ["B8BDFF/1.00", "ABB1FF/1.00", "B8BDFF/1.00", "ABB1FF/1.00", "14163A/1.00"]),
            (Kind::Primary, false, ["5159C8/1.00", "4149BE/1.00", "5159C8/1.00", "4149BE/1.00", "FFFFFF/1.00"]),
            (Kind::Danger, true, ["A8201A/1.00", "A8201A/1.00", "B92C25/1.00", "A8201A/1.00", "FFFFFF/1.00"]),
            (Kind::Danger, false, ["A8201A/1.00", "A8201A/1.00", "B92C25/1.00", "A8201A/1.00", "FFFFFF/1.00"]),
        ];
        for (kind, dark, want) in want {
            let p = Palette::of(&set, dark, accent(&set, dark), 1.0, false);
            let l = Look::new(kind, &p);
            assert_eq!([l.rest[0], l.rest[1], l.hover[0], l.pressed[0], l.ink].map(hex), want, "{kind:?} dark {dark}");
            assert!(l.raised && l.line.a == 0.0);
        }
        let p = Palette::of(&set, false, accent(&set, false), 1.0, false);
        let l = Look::new(Kind::Chosen, &p);
        assert_eq!([l.rest[0], l.ink, l.line].map(hex), ["4149BE/0.13", "4149BE/1.00", "4149BE/0.40"]);
        assert_eq!(Look::new(Kind::Stop, &p).rest.map(hex), ["A8201A/0.12"; 2]);
    }

    /// The same red over glass, on both tones: nothing of it is the glass's.
    #[test]
    fn in_nevoa_the_red_button_reads_in_the_popups_of_glass() {
        let set = set("nevoa");
        for dark in [true, false] {
            let p = Palette::of(&set, dark, accent(&set, dark), 1.0, true).with_popup_material(Some(0.55));
            for tone in [0.0, 0.5, 1.0] {
                let l = Look::new(Kind::Danger, &p.popup_look_of(&set, tone));
                assert_eq!([l.rest[0], l.hover[0], l.pressed[0], l.ink].map(hex), ["A8201A/1.00", "B92C25/1.00", "A8201A/1.00", "FFFFFF/1.00"]);
                for plate in [l.rest, l.hover, l.pressed].concat() {
                    assert!(contrast(l.ink, plate) >= 4.5, "tone {tone}");
                }
            }
        }
    }

    #[test]
    fn today_the_popups_of_glass_keep_their_own_button_for_it() {
        let set = set("hoje");
        for dark in [true, false] {
            let p = Palette::of(&set, dark, accent(&set, dark), 1.0, true).with_popup_material(Some(0.55));
            let p = p.popup_look_of(&set, p.popup_tone());
            let (danger, plain) = (Look::new(Kind::Danger, &p), Look::new(Kind::Neutral, &p));
            assert_eq!((danger.rest, danger.hover, danger.pressed), ([p.button; 2], [p.button_hover; 2], [p.button_pressed; 2]));
            assert_eq!(danger.rest, plain.rest);
        }
    }

    /// Off, plate and label fade as one: the contrasts are the drawing's,
    /// worked out from its opacity on the whole button.
    #[test]
    fn in_nevoa_a_button_that_is_off_fades_whole() {
        let set = set("nevoa");
        for (dark, ground) in grounds() {
            let p = Palette::of(&set, dark, accent(&set, dark), 1.0, false);
            for (kind, want) in [(Kind::Danger, if dark { 3.71 } else { 2.62 }), (Kind::Primary, if dark { 3.17 } else { 2.40 })] {
                let l = Look::new(kind, &p).off(&set, &p);
                let c = contrast(l.ink, over(ground, l.rest[1], l.rest[1].a));
                assert!((c - want).abs() <= 0.12, "{kind:?} dark {dark}: {c:.2}, drawn {want}");
                assert!(!l.raised && l.hover == l.rest);
            }
            assert_eq!(Look::new(Kind::Chosen, &p).off(&set, &p).line.a, 0.0, "one line, not two");
            // On a page it has a hairline then, on glass none.
            let line = around_off(&set, &p);
            assert!((line.wire.a - 0.065).abs() < 1e-3 && line.shadows.iter().all(|s| s.color.a == 0.0));
            let glass = p.with_popup_material(Some(0.55)).popup_look_of(&set, 0.0);
            assert_eq!(around_off(&set, &glass).wire.a, 0.0);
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
