use crate::Point;

use super::Button;

/// A mouse event.
///
/// _**Note:** This type is largely incomplete! If you need to track
/// additional events, feel free to [open an issue] and share your use case!_
///
/// [open an issue]: https://github.com/iced-rs/iced/issues
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// The mouse cursor entered the window.
    CursorEntered,

    /// The mouse cursor left the window.
    CursorLeft,

    /// The mouse cursor was moved
    CursorMoved {
        /// The new position of the mouse cursor
        position: Point,
    },

    /// A mouse button was pressed.
    ButtonPressed(Button),

    /// A mouse button was released.
    ButtonReleased(Button),

    /// The mouse wheel was scrolled.
    WheelScrolled {
        /// The scroll movement.
        delta: ScrollDelta,
    },

    /// A two-finger pinch on a touchpad (lume).
    Pinched {
        /// The change of scale since the last event: positive grows
        /// (zoom in), negative shrinks (zoom out). It is the difference of
        /// two scales, each from 1 at the start; 0 at the start and the end.
        delta: f32,

        /// Where in the gesture this is.
        phase: PinchPhase,
    },
}

/// The part of a pinch an event is of (lume).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinchPhase {
    /// The fingers came down.
    Started,
    /// They moved.
    Moved,
    /// They were lifted.
    Ended,
    /// The compositor took the gesture away.
    Cancelled,
}

/// A scroll movement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScrollDelta {
    /// A line-based scroll movement
    Lines {
        /// The number of horizontal lines scrolled
        x: f32,

        /// The number of vertical lines scrolled
        y: f32,
    },
    /// A pixel-based scroll movement
    Pixels {
        /// The number of horizontal pixels scrolled
        x: f32,
        /// The number of vertical pixels scrolled
        y: f32,
    },
}

impl ScrollDelta {
    /// lume: Whether the fingers just left the touchpad.
    ///
    /// It scrolls nothing, so whoever only follows the fingers can ignore it.
    pub fn is_release(&self) -> bool {
        matches!(self, Self::Pixels { x, y } if *x == 0.0 && *y == 0.0)
    }
}
