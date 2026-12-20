//! lume: motion of whole surfaces, run by the compositor
//! (`lume_surface_motion_v1`).
//!
//! The program draws its surface once, as it is at rest. The compositor takes
//! it there on every frame of the display, whatever the program is doing.

use std::time::Duration;

use iced_core::{Point, Vector};

/// How a surface is presented. `None` leaves a part as it is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Look {
    /// 0 is gone, 1 is as drawn.
    pub opacity: Option<f32>,
    /// The size on screen around a point of the surface, in logical px.
    pub scale: Option<(f32, Point)>,
    /// Logical px away from its place.
    pub offset: Option<Vector>,
}

impl Look {
    /// As it is.
    pub const fn new() -> Self {
        Self { opacity: None, scale: None, offset: None }
    }

    /// This opaque.
    pub const fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = Some(opacity);
        self
    }

    /// This big around `origin`.
    pub const fn scale(mut self, scale: f32, origin: Point) -> Self {
        self.scale = Some((scale, origin));
        self
    }

    /// This far from its place.
    pub const fn offset(mut self, offset: Vector) -> Self {
        self.offset = Some(offset);
        self
    }
}

/// Where a surface is sent, and how it gets there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    /// Where it starts. `None` is from what is on screen.
    pub from: Option<Look>,
    /// Where it ends.
    pub to: Look,
    /// Zero is at once.
    pub duration: Duration,
    /// How the way is covered.
    pub curve: Curve,
    /// When it starts.
    pub start: Start,
}

/// How the way is covered in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Curve {
    /// At one speed.
    Linear,
    /// `1 - (1 - u)^2`
    OutQuad,
    /// Slow at both ends.
    InOutQuad,
    /// Fast, then a calm landing.
    #[default]
    Settle,
    /// A critically damped spring: no overshoot, and it keeps its velocity
    /// when sent elsewhere on its way.
    Spring,
}

/// When a motion starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Start {
    /// At once, with what is on screen.
    #[default]
    Now,
    /// With the next frame the program draws. Those of a surface parked at
    /// 1 x 1 do not count: opening it waits for its real content.
    WithFrame,
}

impl Motion {
    /// To this look, at once.
    pub const fn to(look: Look) -> Self {
        Self {
            from: None,
            to: look,
            duration: Duration::ZERO,
            curve: Curve::Settle,
            start: Start::Now,
        }
    }

    /// From this look instead of what is on screen.
    pub const fn from(mut self, look: Look) -> Self {
        self.from = Some(look);
        self
    }

    /// In this time.
    pub const fn over(mut self, duration: Duration, curve: Curve) -> Self {
        self.duration = duration;
        self.curve = curve;
        self
    }

    /// Starting with the next frame the program draws.
    pub const fn with_frame(mut self) -> Self {
        self.start = Start::WithFrame;
        self
    }
}
