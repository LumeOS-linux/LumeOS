//! What the devices' views share in the new look, on the pieces of the kit.

use cosmic::Element;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Color, Length, Padding};
use cosmic::widget::{self, container};
use lume_ui::text::{self as style, Style};
use lume_ui::tokens;

use super::Msg;
use crate::Look;
use crate::surfaces::kit::{self, PAD};

/// A view's column, as [`kit::column`] for what is borrowed.
pub fn view<'a>(mut col: Vec<Element<'a, Msg>>) -> Element<'a, Msg> {
    col.push(kit::gap(6.0));
    let padding = Padding { top: PAD, ..Padding::ZERO };
    container(widget::column::with_children(col)).padding(padding).width(Length::Fill).into()
}

/// A device's name, and what is said at its end.
pub fn head<'a>(look: &Look, name: &str, said: &str) -> Element<'a, Msg> {
    let said = style::text(said.to_string(), Style::Callout).wrapping(Wrapping::None);
    kit::head(look, name, Some(said.class(cosmic::style::Text::Color(look.fg_subtle)).into()))
}

/// The same inside another panel, the Sound's: a part of it, with less than its title.
pub fn subhead<'a>(look: &Look, name: &str, said: &str) -> Element<'a, Msg> {
    let line = |s: &str, of: Style, strong: bool, ink: Color| {
        style::styled(s.to_string(), of, strong).wrapping(Wrapping::None).class(cosmic::style::Text::Color(ink))
    };
    let name = container(line(name, Style::Headline, true, look.fg)).width(Length::Fill).clip(true);
    let row = widget::row::with_children(vec![name.into(), line(said, Style::Callout, false, look.fg_subtle).into()]);
    container(row.spacing(8).align_y(cosmic::iced::Alignment::Center)).padding([0.0, PAD]).into()
}

/// The line under it: how it is, in as many lines as that takes.
pub fn state<'a>(said: String, ink: Color) -> Element<'a, Msg> {
    state_and_why(said, ink, None)
}

/// The same, with the reason under it in an ink of its own.
pub fn state_and_why<'a>(said: String, ink: Color, why: Option<(String, Color)>) -> Element<'a, Msg> {
    let line = |(said, ink): (String, Color)| {
        style::text(said, Style::Callout).wrapping(Wrapping::Word).class(cosmic::style::Text::Color(ink))
    };
    let said = widget::column::with_capacity(2).push(line((said, ink))).push_maybe(why.map(line));
    container(said).padding(Padding { top: 2.0, right: PAD, bottom: 8.0, left: PAD }).width(Length::Fill).into()
}

/// Whether a battery is to be charged, and is not.
pub fn is_low(level: i32, charging: bool) -> bool {
    !charging && (0..=20).contains(&level)
}

/// The corners of a row, and of a tile of the strip.
pub fn row_radius() -> f32 {
    if kit::nevoa() { tokens::now().control.radius } else { 8.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_battery_is_low_up_to_a_fifth_while_it_does_not_charge() {
        assert!(is_low(0, false) && is_low(20, false));
        assert!(!is_low(21, false) && !is_low(5, true) && !is_low(-1, false));
    }
}
