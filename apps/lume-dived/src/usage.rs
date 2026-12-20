// SPDX-License-Identifier: GPL-3.0-or-later
//! What the voice costs, so a change that makes Dive smarter also shows its price.
//!
//! Eleven Realtime bills the time a connection is open, the same for Max and Mini and the same
//! in silence. Measured on 2026-12-20 against the account's credit counter: 110 credits for one
//! connection of 15 s, 221 for two, and 513 for 70 s, with nothing billed while closed.

/// Credits per connected second.
const CREDITS_PER_SECOND: f64 = 7.33;

/// Credits of a connection that was open for `seconds`.
pub fn credits(seconds: f64) -> u64 {
    (seconds.max(0.0) * CREDITS_PER_SECOND).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_what_the_account_was_billed() {
        assert_eq!(credits(15.0), 110);
        assert!(credits(70.0).abs_diff(513) <= 2);
        assert_eq!(credits(-1.0), 0);
    }
}
