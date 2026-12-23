//! A key of the keyboard, drawn as one: raised, with its name on it.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::Pixels;
use cosmic::widget::container;

use crate::palette::Palette;
use crate::relief::relief;
use crate::shell::button;
use crate::shell::fit::at_least;
use crate::text::{self, Style};
use crate::tokens;

/// The key called `name`.
pub fn key<'a, M: 'a>(name: impl Into<Cow<'a, str>>, palette: Palette) -> Element<'a, M> {
    let t = &tokens::now().key;
    drawn(name.into(), palette, t.height, t.pad_x, t.text)
}

/// A smaller one, for a line of hints.
pub fn small<'a, M: 'a>(name: impl Into<Cow<'a, str>>, palette: Palette) -> Element<'a, M> {
    let t = &tokens::now().key;
    drawn(name.into(), palette, t.height_small, t.pad_x_small, t.text_small)
}

fn drawn<'a, M: 'a>(name: Cow<'a, str>, p: Palette, height: f32, pad_x: f32, size: f32) -> Element<'a, M> {
    let set = tokens::now();
    let name = text::styled(name, Style::Compact, true).size(Pixels(text::px(size))).class(cosmic::style::Text::Color(p.fg));
    // Narrower than tall, it is as wide as it is tall.
    let name = at_least(height - 2.0 * pad_x, name);
    let plate = button::raised(set, &p, [p.control.top, p.control.base]);
    relief(container(name).center_y(height).padding([0.0, pad_x]), plate, set.key.radius).into()
}
