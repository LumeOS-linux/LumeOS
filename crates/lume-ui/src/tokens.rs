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
//!
//! The constants are the values built in. [`now`] is what is in use with the
//! program open: the same, with `[tokens]` of `tuning.toml` on top
//! ([`crate::theme`] follows the file and tells the screens). A `view` takes
//! it once.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use cosmic::iced::Color;

use lume_tokens::values;
pub use lume_tokens::{Pair, Set, now};
// The palette and the texts are not here: `crate::palette`, `crate::text`.
pub use lume_tokens::values::{
    HEADER_COMPACT_H, HEADER_H, HEADER_ICON, RADIUS_CTL, RADIUS_DIALOG, RADIUS_GROUP,
    RADIUS_POPOVER, RADIUS_SELECTION, ROUND_ICON, TAB_ADD_GAP, TAB_CHIP_LIFT_DARK, TAB_CHIP_TINT,
    TAB_GLASS_SHADOW, TAB_H, TAB_INSET, TAB_TEXT, TAB_TRACK_TONES, TAB_W, avatar, bar, card,
    checkbox, control, dialog, dim, dock, edge_fade, field, glance, group, header, hint, island, key,
    label, level, list, menu, neutral_slider, row, scrollbar, segmented, select, sheet, shell, side,
    slider, stepper, switch, tab, tip, toast, wall, well, window,
};

/// Which of [`TAB_TRACK_TONES`] is in use, on both themes.
pub const TAB_TRACK: usize = 0;

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Counts the sets installed so far: a [`crate::palette::Palette`] carries
/// the one it was made of, so that one made of others is never equal to it.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// Reads `[tokens]` of `file` again, whether the values changed. What does
/// not parse, or has a wrong value, is ignored: the last good ones stay.
pub fn refresh(file: &Path) -> bool {
    // The text as last read: settings.json changes far more often, and what
    // was refused is said once.
    static LAST: Mutex<Option<String>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            log::warn!("tokens: {}: {e}", file.display());
            return false;
        }
    };
    if last.as_ref() == Some(&text) {
        return false;
    }
    let tried = match lume_tokens::live::tried(&text) {
        Ok(tried) => tried,
        Err(e) => {
            log::warn!("tokens: {} ignored, the values stay as they were: {e}", file.display());
            *last = Some(text);
            return false;
        }
    };
    *last = Some(text);
    if tried.set == *now() {
        return false;
    }
    for note in &tried.not_followed {
        log::warn!("tokens: {note}: change it in tokens.toml");
    }
    lume_tokens::install(tried.set);
    GENERATION.fetch_add(1, Ordering::AcqRel);
    log::info!("tokens: {} read", file.display());
    true
}

/// The file's values, before the first palette is made.
pub(crate) fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        refresh(&crate::tuning::path());
    });
}

/// A token's colour, as iced has it.
pub const fn color(c: lume_tokens::Color) -> Color {
    Color::from_rgba(c.r, c.g, c.b, c.a)
}

// The modules with colours of their own: the same names, in iced's type.

/// LumeOS toolbar capsules (`glass`).
pub mod glass {
    pub use super::values::glass::*;
    /// The hairline's height: the control's, less 5 above and below.
    pub const DIVIDER_H: f32 = ITEM - 10.0;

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
