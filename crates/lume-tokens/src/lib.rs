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
