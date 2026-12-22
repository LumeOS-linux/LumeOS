//! LumeOS's visual values, one place for all of them: `tokens.toml`. Change
//! a line there and build; `build.rs` turns it into the constants of
//! [`values`]. Nothing generated is kept in git.
//!
//! lume's programs take them through `lume_ui::tokens`, `lume_ui::text` and
//! `lume_ui::palette`; what does not use lume-ui takes this crate, which
//! depends on nothing.

/// A colour, straight alpha, `0.0..=1.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Color {
        Color { r, g, b, a }
    }
}

/// One value for the dark theme and one for the light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pair<T> {
    pub dark: T,
    pub light: T,
}

impl<T: Copy> Pair<T> {
    pub const fn get(&self, dark: bool) -> T {
        if dark { self.dark } else { self.light }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
    Bold,
}

/// A text style: its size and its line's height in px, its weight and the
/// one it takes when emphasized.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub size: f32,
    pub line: f32,
    pub weight: Weight,
    pub emphasized: Weight,
}

/// What a colour of the palette is made of. The opacity of the panels, the
/// cards and the plates is the Settings', and comes later.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Paint {
    /// Itself, with an alpha of its own while the blur is on.
    Color { opaque: Color, blurred: Color },
    /// `amount` of `ink` over `ground`, as opaque as it unless `alpha` says.
    Over { ground: Ground, ink: Ink, amount: f32, alpha: Option<f32> },
    /// The accent, brighter or darker by `scale`.
    Accent { scale: f32, alpha: Option<f32> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ground {
    Panel,
    Pill,
    Card,
    /// The accent made opaque.
    Accent,
    White,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ink {
    Color(Color),
    Accent,
}

/// `tokens.toml`: a module by table, a constant by line.
#[allow(unused_imports)]
pub mod values {
    use crate::*;

    include!(concat!(env!("OUT_DIR"), "/values.rs"));
}
