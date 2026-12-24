// SPDX-License-Identifier: GPL-3.0-or-later
//! The clock that the window, the daemon and `lume-comp` have in common.

/// CLOCK_MONOTONIC in whole milliseconds, rounded down: a moment said this way is never later than it was.
pub fn now_ms() -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    u64::try_from(now.tv_sec).unwrap_or(0) * 1000 + u64::try_from(now.tv_nsec).unwrap_or(0) / 1_000_000
}
