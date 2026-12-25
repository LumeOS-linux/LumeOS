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
        "loop" => "Stopped: it kept starting itself. Turn it off and on to use it again",
        "failed" => "Didn’t change",
        _ => return None,
    })
}

pub const CODES: &[&str] = &["stale", "invalid", "unknown_routine", "unsupported", "not_ready", "in_use", "loop", "failed"];

/// A routine that started too often in a minute rests until then: "Resting until 14:32".
/// `h24` as the bar's clock.
pub fn resting(until_ms: u64, h24: bool) -> String {
    format!("Resting until {}", clock(until_ms, h24))
}

/// The time of day there, by the computer's own time zone.
fn clock(ms: u64, h24: bool) -> String {
    let secs = (ms / 1000) as libc::time_t;
    // SAFETY: an all-zero `tm` is valid; `localtime_r` only writes into it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    said(tm.tm_hour, tm.tm_min, h24)
}

fn said(hour: i32, minute: i32, h24: bool) -> String {
    if h24 {
        return format!("{hour:02}:{minute:02}");
    }
    format!("{}:{minute:02} {}", (hour + 11) % 12 + 1, if hour < 12 { "AM" } else { "PM" })
}

/// Whether the bar's clock counts to 24.
pub fn h24() -> bool {
    use lume_settings_core::{datetime, store};
    store::Store::open(store::default_path()).bool(datetime::KEY_FORMAT_24H, datetime::DEFAULT_FORMAT_24H)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_time_is_said_as_the_bar_says_it() {
        let all = [(0, 5), (11, 59), (12, 0), (14, 32), (23, 7)];
        assert_eq!(all.map(|(h, m)| super::said(h, m, true)), ["00:05", "11:59", "12:00", "14:32", "23:07"]);
        assert_eq!(all.map(|(h, m)| super::said(h, m, false)), ["12:05 AM", "11:59 AM", "12:00 PM", "2:32 PM", "11:07 PM"]);
        assert!(super::resting(1_798_145_460_000, true).starts_with("Resting until "));
    }

    #[test]
    fn every_code_has_words() {
        for c in super::CODES {
            assert!(super::error(c).is_some(), "{c}");
        }
    }
}
