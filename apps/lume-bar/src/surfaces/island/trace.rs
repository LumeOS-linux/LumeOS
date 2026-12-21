// SPDX-License-Identifier: GPL-3.0-or-later
//! The island's frames, off unless LUME_ISLAND_TRACE names a file: when each
//! frame began and what it moved to, when it was drawn, and every layout and
//! view built meanwhile. Written out (appended) once a motion ends, so the
//! frames themselves do no I/O.

use std::io::Write;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

static PATH: LazyLock<Option<String>> =
    LazyLock::new(|| std::env::var("LUME_ISLAND_TRACE").ok().filter(|p| !p.is_empty()));
static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn on() -> bool {
    PATH.is_some()
}

pub fn ms(at: Instant) -> f64 {
    at.saturating_duration_since(*ORIGIN).as_secs_f64() * 1000.0
}

/// Notes `tag` now, with `rest`.
pub fn mark(tag: &str, rest: std::fmt::Arguments<'_>) {
    if on() {
        let line = format!("{:.3} {tag} {rest}\n", ms(Instant::now()));
        if let Ok(mut log) = LOG.lock() {
            log.push(line);
        }
    }
}

pub fn flush() {
    let Some(path) = PATH.as_ref() else { return };
    let Ok(mut log) = LOG.lock() else { return };
    if log.is_empty() {
        return;
    }
    let text: String = log.drain(..).collect();
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(text.as_bytes());
    }
}
