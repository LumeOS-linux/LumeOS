// SPDX-License-Identifier: GPL-3.0-or-later
//! The words of each error `code` of `lume-routined.sock` (CONTRATO, 8), once for
//! every side. The PC speaks English.

/// What the screen shows for an error `code`; None for one it does not know.
pub fn error(code: &str) -> Option<&'static str> {
    Some(match code {
        "stale" => "This routine was changed somewhere else",
        "invalid" => "Something in this routine is not right",
        "unknown_routine" => "This routine is gone",
        "unsupported" => "Update Lume to use this",
        "not_ready" => "Routines are starting",
        "in_use" => "Another setting is using this",
        "loop" => "Stopped: it started too many times in a minute",
        "failed" => "Didn’t change",
        _ => return None,
    })
}

pub const CODES: &[&str] = &["stale", "invalid", "unknown_routine", "unsupported", "not_ready", "in_use", "loop", "failed"];

#[cfg(test)]
mod tests {
    #[test]
    fn every_code_has_words() {
        for c in super::CODES {
            assert!(super::error(c).is_some(), "{c}");
        }
    }
}
