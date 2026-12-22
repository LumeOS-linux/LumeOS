//! lume: a part of a surface that is a lens of the compositor's (Liquid Glass),
//! for a shape that moves on every frame of the program's own: the island's
//! capsule while its spring runs (F73).
//!
//! A widget says what its lens is while it is drawn ([`set`]); what the window
//! drew last is sent together with that frame, right before its commit, and
//! only when it changed. So a lens that stays where it is costs nothing, and a
//! moving one exactly what moved, in step with what is drawn.
//!
//! The compositor captures and blurs what is behind the lens's `area` (which
//! should stay put while the shape moves inside it: then nothing is captured
//! again) and draws the lens in the shape of `rect`, with corners of `radius`.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use iced_core::{Rectangle, window::Id};

/// A surface's lens, in its logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lens {
    /// What is captured behind it: where the shape may go.
    pub area: Rectangle,
    /// Its shape: a rectangle with corners of `radius`. It may go past the
    /// area: only what is inside it is drawn (a notch hanging from the
    /// screen's edge has its top corners above it).
    pub rect: Rectangle,
    pub radius: f32,
}

impl Lens {
    /// Every number of it is one: a lens with a NaN or an infinity is no lens
    /// (it would never equal the one sent, and be sent again on every frame).
    pub fn is_finite(&self) -> bool {
        let finite = |r: &Rectangle| {
            r.x.is_finite() && r.y.is_finite() && r.width.is_finite() && r.height.is_finite()
        };
        finite(&self.area) && finite(&self.rect) && self.radius.is_finite()
    }
}

static SUPPORTED: AtomicBool = AtomicBool::new(false);

/// Whether the compositor can make a part of a surface a lens: otherwise what
/// is [`set`] goes nowhere, and the program should draw as without one.
pub fn is_supported() -> bool {
    SUPPORTED.load(Ordering::Relaxed)
}

/// Said by the platform once it knows.
#[doc(hidden)]
pub fn set_supported(supported: bool) {
    SUPPORTED.store(supported, Ordering::Relaxed);
}

thread_local! {
    /// The window being drawn, and the lens it said it has so far.
    static DRAWING: RefCell<Option<(Id, Option<Lens>)>> = const { RefCell::new(None) };
}

/// The lens of the window being drawn: the last one said during a draw is
/// the one it has. Outside of a draw it does nothing.
pub fn set(lens: Lens) {
    DRAWING.with_borrow_mut(|drawing| {
        if let Some((_, now)) = drawing.as_mut() {
            *now = Some(lens);
        }
    });
}

/// The platform starts drawing `id`: it has no lens unless one is said.
#[doc(hidden)]
pub fn begin(id: Id) {
    DRAWING.with_borrow_mut(|drawing| *drawing = Some((id, None)));
}

/// The platform is done drawing: the window it drew and its lens.
#[doc(hidden)]
pub fn end() -> Option<(Id, Option<Lens>)> {
    DRAWING.with_borrow_mut(Option::take)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draw_has_the_last_lens_said_and_none_otherwise() {
        let lens = |x| Lens {
            area: Rectangle::new([0.0, 0.0].into(), [100.0, 40.0].into()),
            rect: Rectangle::new([x, 0.0].into(), [20.0, 30.0].into()),
            radius: 15.0,
        };
        set(lens(1.0));
        assert_eq!(end(), None, "outside of a draw: nothing");
        let id = Id::unique();
        begin(id);
        assert_eq!(end(), Some((id, None)));
        begin(id);
        set(lens(1.0));
        set(lens(2.0));
        assert_eq!(end(), Some((id, Some(lens(2.0)))));
    }
}
