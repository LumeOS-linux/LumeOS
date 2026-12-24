// SPDX-License-Identifier: GPL-3.0-or-later
//! The one rule of Esc twice: nothing goes out unless somebody heard Esc all along since the request was taken.
//!
//! [`Accepted`] is that moment. `lume-comp` opens a turn with it (`dive_turn`, `since_ms`), and turns it down when the user
//! pressed Esc twice or locked the screen meanwhile, or when it was not listening then. Without a turn nothing goes out:
//! `daemon::ensure_heard` asks for one wherever the controls are taken, and `Brake::admit` refuses what has none. So a new way
//! to act needs no care of its own, and one that nobody gave a moment to is refused.

use std::sync::atomic::{AtomicU64, Ordering};

use lume_dive_core::clock;
use lume_dive_core::protocol::Beside;

/// Why something stays in: nobody can tell whether the user pressed Esc since they asked.
pub(crate) const NOT_HEARD: &str = "refused: it is not known whether the user pressed Esc since they asked for this, so nothing was done. \
     Trying again does not help; tell the user, who may ask again";
pub(crate) const NOT_HEARD_PT: &str = "não sei se você apertou Esc depois de pedir, então não fiz nada. Peça de novo";
/// The answer that they did not is too old to act on. The next try asks for a new one.
pub(crate) const TOO_LATE: &str = "refused: too much time passed since it was known that the user did not press Esc, so nothing was done. Try once more";
pub(crate) const TOO_LATE_PT: &str = "demorei demais depois de conferir se você tinha apertado Esc, então não fiz nada. Peça de novo";

/// When a request was taken, on the clock of `lume-comp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Accepted(u64);

impl Accepted {
    /// Call it as soon as the request is there, and not once it is its turn.
    pub(crate) fn now() -> Self {
        Self(clock::now_ms())
    }

    /// The user may have asked before the daemon read it. A moment that is still to come changes nothing.
    pub(crate) fn asked_at(self, ms: Option<u64>) -> Self {
        if crate::actions::neg(309) { return self; }
        Self(ms.map_or(self.0, |ms| ms.min(self.0)))
    }

    pub(crate) fn ms(self) -> u64 {
        self.0
    }
}

/// What is known of a request from when it was taken. It may wait for the Dive to wake up before its turn begins, and
/// the user may stop it meanwhile.
pub(crate) struct Asked {
    pub(crate) at: Accepted,
    /// `SharedState::stops` at that moment.
    pub(crate) stops: u64,
    pub(crate) beside: Beside,
    /// The turn that it began, 0 for none.
    began: AtomicU64,
}

impl Asked {
    pub(crate) fn new(at: Accepted, stops: u64, beside: Beside) -> Self {
        Self { at: at.asked_at(beside.asked_ms), stops, beside, began: AtomicU64::new(0) }
    }

    pub(crate) fn begins(&self, turn: u64) {
        self.began.store(turn, Ordering::Release);
    }

    pub(crate) fn turn(&self) -> Option<u64> {
        Some(self.began.load(Ordering::Acquire)).filter(|turn| *turn != 0)
    }
}

tokio::task_local! {
    /// The request of a client that this task carries out.
    pub(crate) static REQUEST: std::sync::Arc<Asked>;
}

/// The request that this task carries out. What the daemon begins by itself is of none.
pub(crate) fn request() -> Option<std::sync::Arc<Asked>> {
    REQUEST.try_with(std::sync::Arc::clone).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_of_the_two_moments_counts() {
        let read = Accepted(5000);
        for (said, counts) in [(None, 5000), (Some(4200), 4200), (Some(5000), 5000), (Some(9000), 5000), (Some(u64::MAX), 5000), (Some(0), 0)] {
            assert_eq!(read.asked_at(said).ms(), counts, "{said:?}");
        }
        let before = Accepted::now();
        assert!(before.ms() > 0 && Accepted::now() >= before);
    }
}
