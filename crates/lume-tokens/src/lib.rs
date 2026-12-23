//! LumeOS's visual values, one place for all of them: `tokens.toml`. Change
//! a line there and build; `build.rs` turns it into the constants of
//! [`values`]. Nothing generated is kept in git.
//!
//! lume's programs take them through `lume_ui::tokens`, `lume_ui::text` and
//! `lume_ui::palette`; what does not use lume-ui takes this crate, which
//! depends on nothing.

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
