//! Top/bottom edge-fade cover for scrolling lists (lumeos's
//! `components/ListEdgeFade.qml`).
//!
//! A scrolling list melts into the card behind it where the viewport clips a
//! row, rather than ending on a hard cut. This is a flat gradient COVER in the
//! plate's colour (opaque at the edge, transparent `height` px in) laid over
//! the list in a [`Stack`], never an alpha mask — masking a list puts its text
//! into an offscreen texture and loses subpixel crispness. All pointer and
//! wheel events pass straight through the covers to the list underneath.
//!
//! In the new look there is no cover over a clear plate ([`covered`]).

use std::f32::consts::PI;

use cosmic::Element;
use cosmic::iced::alignment::Vertical;
use cosmic::iced::gradient::Linear;
use cosmic::iced::widget::Stack;
use cosmic::iced::{Background, Color, Gradient, Length, Radians};
use cosmic::widget;

/// Default cover height in logical pixels (`ListEdgeFade.qml`: `reach: 28`).
pub const DEFAULT_HEIGHT: f32 = crate::tokens::edge_fade::HEIGHT;

/// Stacks `list` with top and/or bottom gradient covers in `plate`'s flat
/// colour fading to transparent.
///
/// The caller decides `top` and `bottom` from the scroll position (for example
/// via [`super::fast_wheel::Viewport::can_scroll_up`] and `can_scroll_down`).
/// The covers do not capture pointer, click or wheel events.
pub fn edge_fade<'a, M: 'a>(
    list: impl Into<Element<'a, M>>,
    plate: Color,
    top: bool,
    bottom: bool,
    height: f32,
) -> Element<'a, M> {
    edge_fade_strength(list, plate, if top { 1.0 } else { 0.0 }, if bottom { 1.0 } else { 0.0 }, height)
}

/// Same as [`edge_fade`], with continuous `0.0..=1.0` edge strengths matching
/// `ListEdgeFade.qml`'s `above` / `below` ramp (see
/// [`super::fast_wheel::Viewport::above`] and `below`).
pub fn edge_fade_strength<'a, M: 'a>(
    list: impl Into<Element<'a, M>>,
    plate: Color,
    top: f32,
    bottom: f32,
    height: f32,
) -> Element<'a, M> {
    faded(crate::tokens::now().nevoa(), list, plate, top, bottom, height)
}

/// Whether the plate's colour hides a list's end: a clear one laid over the
/// glass it is already on is a band of its own, more opaque than the sheet and
/// square over its round corners. Today's look keeps what it draws.
fn covered(nevoa: bool, plate: Color) -> bool {
    !nevoa || plate.a >= 0.0
}

fn faded<'a, M: 'a>(
    nevoa: bool,
    list: impl Into<Element<'a, M>>,
    plate: Color,
    top: f32,
    bottom: f32,
    height: f32,
) -> Element<'a, M> {
    // Always keep `list` at index 0 of a `Stack` so toggling `top`/`bottom`
    // never changes the root widget type and resets the list's scroll state.
    let mut stack = Stack::new().push(list);
    let h = if covered(nevoa, plate) { height.max(0.0) } else { 0.0 };
    let top = top.clamp(0.0, 1.0);
    let bottom = bottom.clamp(0.0, 1.0);

    if h > 0.0 && top > 0.0 {
        stack = stack.push(cover(plate, top, h, true));
    }
    if h > 0.0 && bottom > 0.0 {
        stack = stack.push(cover(plate, bottom, h, false));
    }

    stack.clip(true).into()
}

fn cover<'a, M: 'a>(plate: Color, strength: f32, height: f32, at_top: bool) -> Element<'a, M> {
    let strip = widget::container(widget::Space::new())
        .width(Length::Fill)
        .height(height)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Gradient(fade_gradient(plate, strength, at_top))),
                ..Default::default()
            }
        })));

    if at_top {
        strip.into()
    } else {
        widget::container(strip)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Vertical::Bottom)
            .into()
    }
}

/// Top-to-bottom linear gradient (`Radians(PI)` maps stop 0.0 to the top edge
/// and stop 1.0 to the bottom edge in iced's `Radians::to_distance`). Both
/// stops share `plate`'s RGB so alpha interpolation never darkens light plates.
fn fade_gradient(plate: Color, strength: f32, at_top: bool) -> Gradient {
    let solid = Color { a: plate.a * strength.clamp(0.0, 1.0), ..plate };
    let clear = Color { a: 0.0, ..plate };
    let (top_color, bottom_color) = if at_top { (solid, clear) } else { (clear, solid) };
    Gradient::Linear(Linear::new(Radians(PI)).add_stop(0.0, top_color).add_stop(1.0, bottom_color))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list and its covers.
    fn layers(nevoa: bool, alpha: f32) -> usize {
        let plate = Color::from_rgba(0.97, 0.97, 0.97, alpha);
        let list = widget::Space::new();
        faded::<()>(nevoa, list, plate, 1.0, 0.5, DEFAULT_HEIGHT).as_widget().children().len()
    }

    #[test]
    fn in_nevoa_a_clear_plate_does_not_cover_the_list() {
        assert_eq!((layers(true, 0.86), layers(true, 0.99)), (1, 1), "on glass the list alone");
        assert_eq!(layers(true, 1.0), 3, "a solid plate hides its ends");
        assert_eq!((layers(false, 0.55), layers(false, 1.0)), (3, 3), "today's look as it was");
    }

    #[test]
    fn gradient_keeps_plate_rgb_and_direction() {
        let plate = Color::from_rgba(0.97, 0.97, 0.97, 1.0);

        let Gradient::Linear(top) = fade_gradient(plate, 1.0, true);
        let s0 = top.stops[0].unwrap();
        let s1 = top.stops[1].unwrap();
        assert_eq!(s0.offset, 0.0);
        assert_eq!(s0.color, plate);
        assert_eq!(s1.offset, 1.0);
        assert_eq!(s1.color, Color { a: 0.0, ..plate });

        let Gradient::Linear(bottom) = fade_gradient(plate, 0.5, false);
        let b0 = bottom.stops[0].unwrap();
        let b1 = bottom.stops[1].unwrap();
        assert_eq!(b0.color, Color { a: 0.0, ..plate });
        assert_eq!(b1.color, Color { a: 0.5, ..plate });
    }
}
