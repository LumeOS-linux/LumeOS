//! The keyboard layouts of the seat's keymap and the active one
//! (`wl_keyboard.keymap` and the group of `wl_keyboard.modifiers`). iced's
//! keyboard events carry neither, and a lock screen has to show which layout
//! the password is being typed in.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

static ACTIVE: AtomicU32 = AtomicU32::new(0);
static KEYMAP: Mutex<String> = Mutex::new(String::new());

pub(crate) fn set_keymap(keymap: String) {
    if let Ok(mut k) = KEYMAP.lock() {
        *k = keymap;
    }
}

pub(crate) fn set_active(group: u32) {
    ACTIVE.store(group, Ordering::Relaxed);
}

/// The last keymap the compositor sent (xkb text format; empty before the
/// first one) and the active layout's index in it.
pub fn current() -> (String, u32) {
    let keymap = KEYMAP.lock().map(|k| k.clone()).unwrap_or_default();
    (keymap, ACTIVE.load(Ordering::Relaxed))
}
