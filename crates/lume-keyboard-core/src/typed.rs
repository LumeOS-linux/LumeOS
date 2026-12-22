// SPDX-License-Identifier: GPL-3.0-only

//! Text on its way out of the keyboard.

use std::fmt;

use zeroize::Zeroize;

/// What a key typed. Its `Debug` says nothing of it, not even how long it is;
/// each copy is wiped when it is dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct Typed(String);

impl Typed {
    pub fn new(text: impl Into<String>) -> Typed {
        Typed(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Typed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Typed(…)")
    }
}

impl Drop for Typed {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}
