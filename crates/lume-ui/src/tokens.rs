//! Every visual value of lume-ui: sizes, gaps, radii, mixes, shadows and
//! fixed colours of each widget (px, logical). They are written in
//! `crates/lume-tokens/tokens.toml`, one line each with its reason: change a
//! value there and every app follows. The widgets read them from here; what
//! stays in the widgets is geometry (the SVG glyphs, the rim's mesh) and
//! arithmetic on these values.
//!
//! The colour palette ([`crate::palette`]) and the text styles
//! ([`crate::text::Style`]) take theirs from the same file. The motion is in
//! [`crate::anim`].
//!
//! A mix (`f32` in `0..=1`) is how much of an ink goes over a base:
//! `palette::over(base, ink, mix)`. A [`Pair`] is a value for dark and for
//! light.

use cosmic::iced::Color;

pub use lume_tokens::Pair;
use lume_tokens::values;
pub use lume_tokens::values::*;

/// Which of [`TAB_TRACK_TONES`] is in use, on both themes.
pub const TAB_TRACK: usize = 0;

/// A token's colour, as iced has it.
pub(crate) const fn color(c: lume_tokens::Color) -> Color {
    Color::from_rgba(c.r, c.g, c.b, c.a)
}

// The modules with colours of their own: the same names, in iced's type.

/// LumeOS toolbar capsules (`glass`).
pub mod glass {
    pub use super::values::glass::*;

    pub mod dark {
        use super::super::{Color, color, values};
        pub use values::glass::dark::*;
        pub const FILL: Color = color(values::glass::dark::FILL);
        pub const SHADOW: Color = color(values::glass::dark::SHADOW);
        pub const FG: Color = color(values::glass::dark::FG);
    }

    pub mod light {
        use super::super::{Color, color, values};
        pub use values::glass::light::*;
        pub const FILL: Color = color(values::glass::light::FILL);
        pub const SHADOW: Color = color(values::glass::light::SHADOW);
        pub const FG: Color = color(values::glass::light::FG);
    }
}

/// The unified toolbar (`unified`).
pub mod unified {
    use super::{Color, color, values};
    pub use values::unified::*;
    pub const STRIP_DARK: Color = color(values::unified::STRIP_DARK);
    pub const STRIP_LIGHT: Color = color(values::unified::STRIP_LIGHT);
    pub const TITLE_DARK: Color = color(values::unified::TITLE_DARK);
    pub const TITLE_LIGHT: Color = color(values::unified::TITLE_LIGHT);
    pub const SUBTITLE: Color = color(values::unified::SUBTITLE);
}

/// The window's traffic lights drawn by the app (`lights`).
pub mod lights {
    use super::{Color, color, values};
    pub use values::lights::*;
    pub const CLOSE: Color = color(values::lights::CLOSE);
    pub const MINIMIZE: Color = color(values::lights::MINIMIZE);
    pub const ZOOM: Color = color(values::lights::ZOOM);
    pub const GREY_DARK: Color = color(values::lights::GREY_DARK);
    pub const GREY_LIGHT: Color = color(values::lights::GREY_LIGHT);
}
