// SPDX-License-Identifier: GPL-3.0-or-later
//! Observer mode: a process that only LOOKS at the machine
//! (`lume-bar --preview`, which runs next to the real bar, often from a
//! terminal of the live session). The services that act on their own (the
//! lid policy, the window decorations, "Always Active", the software
//! dimming) and the brightness writers then do nothing but tell.

use std::sync::atomic::{AtomicBool, Ordering};

static OBSERVER: AtomicBool = AtomicBool::new(false);

/// This process acts on nothing. Before any service is spawned; for good.
pub fn set() {
    OBSERVER.store(true, Ordering::Relaxed);
}

pub fn on() -> bool {
    OBSERVER.load(Ordering::Relaxed)
}
