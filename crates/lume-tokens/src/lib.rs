//! LumeOS's visual values, one place for all of them: `tokens.toml`. Change
//! a line there and build; `build.rs` turns it into the constants of
//! [`values`]. Nothing generated is kept in git.
//!
//! lume's programs take them through `lume_ui::tokens`, `lume_ui::text` and
//! `lume_ui::palette`; what does not use lume-ui takes this crate, which
//! depends on nothing.

pub mod dots;
mod types;
pub use types::*;

#[cfg(feature = "live")]
pub mod live;
#[cfg(feature = "live")]
mod read;

use std::sync::atomic::{AtomicPtr, Ordering};

/// The values as they were built: a module by table, a constant by line.
#[allow(unused_imports)]
pub mod values {
    use crate::*;

    include!(concat!(env!("OUT_DIR"), "/values.rs"));
}

/// The same, as one value: a struct by table, a field by line.
pub mod set {
    include!(concat!(env!("OUT_DIR"), "/set.rs"));
}
pub use set::Set;

impl Set {
    /// Whether it is the new look. Only for a widget drawn another way in it,
    /// where no value would do; it goes with `hoje`. A program asks
    /// it in one module at most, for what no token settles.
    pub fn nevoa(&self) -> bool {
        self.visual == "nevoa"
    }
}

impl Ground {
    /// The colour of a ground that is no other token's: `white`. None of those
    /// that are, which who paints has at hand.
    pub const fn fixed(self) -> Option<Color> {
        match self {
            Ground::White => Some(Color::new(1.0, 1.0, 1.0, 1.0)),
            Ground::Panel | Ground::Pill | Ground::Card | Ground::Accent => None,
        }
    }
}

/// Whether the compositor's glass is of the values built in here, by the hash
/// it tells (`popup_glass` in its answer to `popup_tones`): with others, the
/// sheet a program draws and the glass under it would not agree. The one
/// place that is settled. None: it tells none, as those of before the hash,
/// which were all built with today's.
pub fn glass_agrees(theirs: Option<&str>) -> bool {
    agrees(theirs, values::popup_glass::STAMP, values::VISUAL == "hoje")
}

/// [`glass_agrees`], from the compositor running, which is remembered: only
/// for the answer of the one this program is drawn by.
pub fn glass_heard(theirs: Option<&str>) -> bool {
    let agrees = glass_agrees(theirs);
    FOREIGN.store(theirs.is_some() && !agrees, std::sync::atomic::Ordering::Relaxed);
    agrees
}

/// Whether the compositor running told that its glass is of other values.
pub fn glass_foreign() -> bool {
    FOREIGN.load(std::sync::atomic::Ordering::Relaxed)
}

static FOREIGN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn agrees(theirs: Option<&str>, stamp: &str, silent: bool) -> bool {
    theirs.map_or(silent, |theirs| theirs == stamp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glass_of_other_values_is_remembered() {
        assert!(!glass_heard(Some("0123456789abcdef")) && glass_foreign());
        assert_eq!(glass_heard(None), glass_agrees(None));
        assert!(!glass_foreign(), "it told none");
        glass_heard(Some("0123456789abcdef"));
        assert!(glass_heard(Some(values::popup_glass::STAMP)) && !glass_foreign());
    }

    #[test]
    fn the_glass_is_used_only_with_the_same_values() {
        for silent in [true, false] {
            assert!(agrees(Some("00c0ffee00c0ffee"), "00c0ffee00c0ffee", silent));
            assert!(!agrees(Some("0123456789abcdef"), "00c0ffee00c0ffee", silent));
            assert!(!agrees(Some(""), "00c0ffee00c0ffee", silent));
        }
        assert!(agrees(None, "00c0ffee00c0ffee", true), "from before the hash, with today's values");
        assert!(!agrees(None, "00c0ffee00c0ffee", false), "and with the new ones");
        assert!(glass_agrees(Some(values::popup_glass::STAMP)));
    }
}

/// The set in use when it is not the one built in.
static NOW: AtomicPtr<Set> = AtomicPtr::new(std::ptr::null_mut());

/// Every value now: as built, unless `[tokens]` of `tuning.toml` says
/// otherwise. A pointer's load, no lock and no file: a `view` takes it once
/// and draws the whole frame from the same set.
#[inline]
pub fn now() -> &'static Set {
    let set = NOW.load(Ordering::Acquire);
    // SAFETY: null, or a `Set` that `install` leaked: valid for good, and
    // never written again.
    unsafe { set.as_ref() }.unwrap_or(&set::FACTORY)
}

/// `set` is the one in use from now on. It stays in memory for good (a view
/// may still be drawing from the one before): a few KB for each change tried.
pub fn install(set: Set) {
    let set = Box::into_raw(Box::new(set));
    NOW.store(set, Ordering::Release);
}

/// The accent: `chosen` (settings.json `accent`), or, while the user picked
/// none (no key, an empty one, or no colour in it), the token's. Everyone who
/// reads the key asks here, so that all of them show the same.
pub fn accent(chosen: Option<&str>, dark: bool) -> Color {
    chosen.and_then(Color::parse).unwrap_or(match now().palette.accent.get(dark) {
        Paint::Color { opaque, .. } => opaque,
        // The reader refuses it as a mix.
        _ => Color::new(0.0, 0.0, 0.0, 1.0),
    })
}
