// SPDX-License-Identifier: GPL-3.0-or-later
//! A key of the user on its way through Dive.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Text that never shows up in a log: printing it says only that it is there. It is written out in
/// one place, the message the HUD sends to the daemon.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text itself, for the place that uses it.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}
