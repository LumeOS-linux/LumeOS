//! The bar's log, to stderr (the journal, under its service: `journalctl
//! --user -u lume-bar`). Warnings and errors; RUST_LOG (env_logger's syntax)
//! for more.
//!
//! The same message is written once every `WINDOW`, then with how many times
//! it came meanwhile; a line of code that keeps finding new things to say is
//! held to `PER_SITE` of them.
//!
//! No message may carry what the user copied, typed, dictated or had read by
//! OCR, nor a password: say what failed, not on what.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use log::{Level, LevelFilter, Log, Metadata, Record};

const WINDOW: Duration = Duration::from_secs(600);
const PER_SITE: u32 = 20;
/// Messages remembered at most.
const KEPT: usize = 512;

/// Libraries whose info and debug lines quote the text on screen or whole
/// D-Bus messages (notifications): never below a warning, whatever RUST_LOG.
const CAPPED: &[&str] = &["cosmic_text", "zbus", "zvariant"];

struct Logger {
    inner: env_logger::Logger,
    limit: Mutex<Limit>,
    /// Under systemd: each line carries its priority ("<4>").
    journal: bool,
}

pub fn init() {
    let inner = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).build();
    let max = inner.filter();
    let journal = std::env::var_os("JOURNAL_STREAM").is_some();
    if log::set_boxed_logger(Box::new(Logger { inner, limit: Mutex::default(), journal })).is_ok() {
        log::set_max_level(max.max(LevelFilter::Error));
    }
}

fn capped(meta: &Metadata) -> bool {
    meta.level() > Level::Warn
        && CAPPED.iter().any(|c| meta.target().strip_prefix(c).is_some_and(|rest| rest.is_empty() || rest.starts_with("::")))
}

impl Log for Logger {
    fn enabled(&self, meta: &Metadata) -> bool {
        !capped(meta) && self.inner.enabled(meta)
    }

    fn log(&self, record: &Record) {
        if capped(record.metadata()) || !self.inner.matches(record) {
            return;
        }
        let text = record.args().to_string();
        let site = hash(&(record.target(), record.file(), record.line()));
        let missed = {
            let mut limit = self.limit.lock().unwrap_or_else(|e| e.into_inner());
            match limit.pass(site, hash(&(site, &text)), Instant::now()) {
                Some(missed) => missed,
                None => return,
            }
        };
        let priority = match record.level() {
            _ if !self.journal => "",
            Level::Error => "<3>",
            Level::Warn => "<4>",
            Level::Info => "<6>",
            _ => "<7>",
        };
        let again = if missed > 0 { format!(" ({missed} more since the last time)") } else { String::new() };
        // One line each: a message of several would lose its priority.
        let text = text.replace('\n', " | ");
        // Not eprintln!: it panics when stderr is gone.
        let _ = writeln!(std::io::stderr(), "{priority}{} {}: {text}{again}", record.level(), record.target());
    }

    fn flush(&self) {}
}

fn hash(of: &impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    of.hash(&mut h);
    h.finish()
}

struct Seen {
    since: Instant,
    /// Not written since then.
    missed: u32,
}

#[derive(Default)]
struct Limit {
    messages: HashMap<u64, Seen>,
    /// What each line of code wrote in its window.
    sites: HashMap<u64, (Instant, u32)>,
}

impl Limit {
    /// Whether the message goes out: how many like it did not since the last.
    fn pass(&mut self, site: u64, message: u64, now: Instant) -> Option<u32> {
        let mut missed = 0;
        if let Some(seen) = self.messages.get_mut(&message) {
            if now.duration_since(seen.since) < WINDOW {
                seen.missed += 1;
                return None;
            }
            missed = seen.missed;
        }
        let (since, wrote) = self.sites.entry(site).or_insert((now, 0));
        if now.duration_since(*since) >= WINDOW {
            (*since, *wrote) = (now, 0);
        }
        if *wrote >= PER_SITE {
            return None;
        }
        *wrote += 1;
        if self.messages.len() >= KEPT {
            self.messages.retain(|_, s| now.duration_since(s.since) < WINDOW);
            if self.messages.len() >= KEPT {
                self.messages.clear();
            }
        }
        self.messages.insert(message, Seen { since: now, missed: 0 });
        Some(missed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_message_once_a_window_with_its_count() {
        let (mut l, t) = (Limit::default(), Instant::now());
        assert_eq!(l.pass(1, 10, t), Some(0));
        assert_eq!(l.pass(1, 10, t + Duration::from_secs(1)), None);
        assert_eq!(l.pass(1, 10, t + Duration::from_secs(2)), None);
        // Another message of the same line is not held by it.
        assert_eq!(l.pass(1, 11, t + Duration::from_secs(2)), Some(0));
        assert_eq!(l.pass(1, 10, t + WINDOW), Some(2));
    }

    #[test]
    fn a_line_that_always_says_something_new_is_held() {
        let (mut l, t) = (Limit::default(), Instant::now());
        let wrote = (0..500).filter(|i| l.pass(1, 100 + i, t).is_some()).count();
        assert_eq!(wrote, PER_SITE as usize);
        assert_eq!(l.pass(2, 7, t), Some(0));
        assert_eq!(l.pass(1, 999, t + WINDOW), Some(0));
    }

    #[test]
    fn text_and_messages_are_never_quoted() {
        let meta = |target, level| Metadata::builder().target(target).level(level).build();
        assert!(capped(&meta("cosmic_text::font::fallback", Level::Debug)));
        assert!(capped(&meta("zbus", Level::Trace)));
        assert!(!capped(&meta("cosmic_text::shape", Level::Warn)));
        assert!(!capped(&meta("zbus_names_else", Level::Info)));
    }
}
