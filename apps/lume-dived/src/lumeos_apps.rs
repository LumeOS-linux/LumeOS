// SPDX-License-Identifier: GPL-3.0-or-later
//! What may be done in the programs of LumeOS, which say nothing of themselves to accessibility.

use lume_wm::{DiveInputOp, WmWindow};

use crate::risk::Verdict;

/// Whether `ops` may go to `front`, when that is one of them: `None` leaves it to the rule for all
/// programs. `asked` is the request in the words of the user, and `said` what the model calls the target.
///
/// It comes after what holds for every window (the Dive is on, no stop, no terminal, not a blocked one)
/// and before accessibility is asked for anything.
pub fn verdict(_front: &WmWindow, _ops: &[DiveInputOp], _asked: &str, _said: &str) -> Option<Verdict> {
    None
}

/// Whether `front` is one of the programs with a rule here, by its process and the file it runs. They alone get clicks and
/// keys that act without describing their screen, and [`verdict`] judges each.
pub(crate) fn is_one(_front: &WmWindow) -> bool {
    false
}
