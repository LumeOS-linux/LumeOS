// SPDX-License-Identifier: GPL-3.0-only

/// Nothing under `info` in this process's log from now on, of any crate and
/// whatever `RUST_LOG` says. At `trace` a text is told as it is drawn, and the
/// accents of a key are drawn when it is held: a password's letter. To be
/// called right after the logger is set up, which sets the level.
pub fn limit_log() {
    log::set_max_level(log::max_level().min(log::LevelFilter::Info));
}
