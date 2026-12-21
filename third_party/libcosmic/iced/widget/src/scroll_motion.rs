//! lume: how the suite's scrollables move.
//!
//! [`trace`]: with `LUME_SCROLL_TRACE=1` in the environment, every wheel
//! event a scrollable takes and every frame it draws is written to stderr as
//! `lume-scroll <unix µs> <what> <value> <offset>`, for the bench to measure
//! the motion frame by frame. Off, it costs one relaxed load.

use std::sync::OnceLock;

fn tracing() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LUME_SCROLL_TRACE").is_some_and(|v| v == "1"))
}

/// Writes one line of the trace (see the module), when it is on.
pub fn trace(what: &str, value: f32, offset: f32) {
    if tracing() {
        let us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_micros());
        eprintln!("lume-scroll {us} {what} {value:.3} {offset:.2}");
    }
}
