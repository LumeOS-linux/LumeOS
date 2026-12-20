// SPDX-License-Identifier: GPL-3.0-only
//! Off unless `LUME_TERM_TRACE=1`: one line on stderr per mark, stamped like
//! `WAYLAND_DEBUG` (`[HH:MM:SS.µs]`, UTC), so both read as one timeline.

use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("LUME_TERM_TRACE").is_some_and(|v| v == "1"));

pub fn on() -> bool {
    *ON
}

pub fn mark(what: std::fmt::Arguments<'_>) {
    if !on() {
        return;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let day = now.as_secs() % 86_400;
    eprintln!(
        "[{:02}:{:02}:{:02}.{:06}] lume-term: {what}",
        day / 3600,
        day / 60 % 60,
        day % 60,
        now.subsec_micros()
    );
}
