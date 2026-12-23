//! The closed field of a list of choices: the one in use and two arrows, on a
//! raised control. The list itself is its owner's, in a popup of its own.

use std::borrow::Cow;
use std::rc::Rc;

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Color, Length, Padding, Pixels};
use cosmic::widget::{self, svg};

use crate::palette::Palette;
use crate::relief::Relief;
use crate::shell::button::{Size, lifted, plate, ring};
use crate::shell::lift::Lift;
use crate::text::{self, Style};
use crate::tokens::{self, Set};

/// Up and down: it opens a list, over the field and under it.
const ARROWS: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="none" stroke="#2e3436" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M8 10l4-4 4 4M8 14l4 4 4-4"/></svg>"##;

/// The field's plate at rest (held down while its list is open), under the
/// pointer and pressed, its ink and its arrows'.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    rest: [Color; 2],
    hover: [Color; 2],
    pressed: [Color; 2],
    ink: Color,
    arrows: Color,
    raised: bool,
}

impl Look {
    fn new(set: &Set, p: &Palette, on: bool, open: bool) -> Look {
        let (c, share) = (&p.control, set.control.dimmed);
        let look = Look {
            rest: [c.top, c.base],
            hover: [c.hover; 2],
            pressed: [c.pressed; 2],
            ink: p.fg,
            arrows: p.fg_subtle,
            raised: true,
        };
        match (on, open) {
            (true, false) => look,
            (true, true) => Look { rest: look.pressed, hover: look.pressed, raised: false, ..look },
            (false, _) => {
                let rest = look.rest.map(|c| Color { a: c.a * share, ..c });
                Look { rest, hover: rest, pressed: rest, ink: p.off(look.ink, share), arrows: p.off(look.arrows, share), raised: false }
            }
        }
    }
}

/// The field that says `current`, held down while its list is `open`.
/// Without a message to send it is off.
pub fn select<'a, M: Clone + 'static>(
    current: impl Into<Cow<'a, str>>,
    open: bool,
    on_press: Option<M>,
    width: impl Into<Length>,
    p: Palette,
) -> Element<'a, M> {
    with_icon(None, current, open, on_press, width, p)
}

/// The same with something before what it says: the app's icon.
pub fn with_icon<'a, M: Clone + 'static>(
    icon: Option<Element<'a, M>>,
    current: impl Into<Cow<'a, str>>,
    open: bool,
    on_press: Option<M>,
    width: impl Into<Length>,
    p: Palette,
) -> Element<'a, M> {
    let set = tokens::now();
    let current: Cow<'a, str> = current.into();
    let (t, m) = (&set.select, Size::Normal.measures(set));
    let look = Look::new(set, &p, on_press.is_some(), open);
    let width = width.into();
    let (ink, faint) = (look.ink, look.arrows);
    let said = vec![
        text::text(current, Style::Control)
            .size(Pixels(text::px(m.text)))
            .wrapping(Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .width(width)
            .class(cosmic::style::Text::Color(ink))
            .into(),
        svg(svg::Handle::from_memory(ARROWS))
            .width(t.arrows)
            .height(t.arrows)
            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(faint) })))
            .into(),
    ];
    let content = widget::row::with_children(icon.into_iter().chain(said).collect::<Vec<Element<'a, M>>>()).spacing(t.gap).align_y(Alignment::Center);
    let content = widget::container(content).center_y(m.height).padding(Padding { left: t.pad_l, right: t.pad_r, ..Padding::ZERO });
    let style = move |fill: [Color; 2], focused: bool| {
        let mut s = widget::button::Style::new();
        s.background = Some(plate(fill));
        s.border_radius = m.radius.into();
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        if focused {
            ring(&mut s, set, &p);
        }
        s
    };
    let button = widget::button::custom(content)
        .padding(0)
        .width(width)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |focused, _| style(look.rest, focused)),
            disabled: Box::new(move |_| style(look.rest, false)),
            hovered: Box::new(move |focused, _| style(look.hover, focused)),
            pressed: Box::new(move |focused, _| style(look.pressed, focused)),
        })
        .on_press_maybe(on_press);
    let mut under = lifted(set, &p);
    if !look.raised {
        under = Relief { shadows: Default::default(), ..under };
    }
    crate::shell::focus::ring(Lift::new(button, under, m.radius), m.radius, &p).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The values are written here by hand: today's button's, and the
    /// approved drawing's.
    #[test]
    fn it_looks_as_the_raised_control_it_is() {
        let hex = |c: Color| {
            let [r, g, b, a] = c.into_rgba8();
            format!("{r:02X}{g:02X}{b:02X}/{:.2}", f32::from(a) / 255.0)
        };
        for (visual, dark, want) in [
            ("hoje", true, ["38383D/1.00", "38383D/1.00", "45454A/1.00", "2E2E33/1.00", "F5F7FC/1.00", "98A0B0/1.00"]),
            ("hoje", false, ["E8E8EB/1.00", "E8E8EB/1.00", "D9D9DB/1.00", "CCCCCF/1.00", "1D1D1F/1.00", "636770/1.00"]),
            ("nevoa", true, ["FFFFFF/0.15", "FFFFFF/0.10", "FFFFFF/0.19", "FFFFFF/0.10", "F4F4F2/1.00", "C6C8CD/1.00"]),
            ("nevoa", false, ["FFFFFF/1.00", "F3F3F5/1.00", "FFFFFF/1.00", "F3F3F5/1.00", "1A1B1E/1.00", "4C4E54/1.00"]),
        ] {
            let set = lume_tokens::live::tried(&format!("[tokens]\nvisual = \"{visual}\"\n")).unwrap().set;
            let p = Palette::of(&set, dark, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false);
            let l = Look::new(&set, &p, true, false);
            assert_eq!([l.rest[0], l.rest[1], l.hover[0], l.pressed[0], l.ink, l.arrows].map(hex), want, "{visual} dark {dark}");
            // Its list open, it stays down; off, it is flat and says less.
            let open = Look::new(&set, &p, true, true);
            assert_eq!((open.rest, open.hover, open.raised), (l.pressed, l.pressed, false));
            let off = Look::new(&set, &p, false, false);
            assert!(!off.raised && off.rest[0].a < l.rest[0].a && off.ink.a == 1.0 && off.ink != l.ink);
        }
    }
}
