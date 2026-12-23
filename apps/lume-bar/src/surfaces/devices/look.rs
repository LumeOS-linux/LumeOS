//! What the devices' views share in the new look, on the pieces of the kit.

use cosmic::Element;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Background, Border, Color, Length, Padding};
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

/// The line under it: how it is, in as many lines as that takes.
pub fn state<'a>(said: String, ink: Color) -> Element<'a, Msg> {
    let said = style::text(said, Style::Callout).wrapping(Wrapping::Word).class(cosmic::style::Text::Color(ink));
    container(said).padding(Padding { top: 2.0, right: PAD, bottom: 8.0, left: PAD }).width(Length::Fill).into()
}

/// A short bar as full as the battery is (`level`, in percent; under zero it
/// is not known), as the desktop's widgets have it.
pub fn level_bar<'a>(look: &Look, level: i32, charging: bool, width: f32) -> Element<'a, Msg> {
    const H: f32 = 5.0;
    let end = |ink: Color, width: f32| {
        container(widget::Space::new().width(width).height(H)).class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(ink)),
                border: Border { radius: (H / 2.0).into(), ..Default::default() },
                ..Default::default()
            }
        })))
    };
    let ink = if is_low(level, charging) { look.danger } else { look.success };
    let filled = width * level.clamp(0, 100) as f32 / 100.0;
    let mut layers = vec![end(look.control.fill_2, width).into()];
    if filled > 0.0 {
        // Never narrower than its round ends.
        layers.push(end(ink, filled.max(H)).into());
    }
    cosmic::iced::widget::Stack::with_children(layers).width(width).height(H).into()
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
