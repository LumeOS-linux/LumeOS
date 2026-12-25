// SPDX-License-Identifier: GPL-3.0-or-later
//! settings.json, parsed once for the whole bar.
//!
//! `lume_shell_core::shell::settings()` reads and parses the file on every
//! call, and the bar asked for it on the UI thread several times per pointer
//! event (the output the bar belongs on is part of every surface event). Here
//! the parsed value is kept, and only the watcher's thread (`settings_stream`)
//! and the minute's safety net read the disk again, before their message goes
//! out: whoever handles `SettingsChanged` finds the new value in place.

use std::sync::{Arc, Mutex, PoisonError, RwLock};

use serde_json::Value;

static CACHE: RwLock<Option<Arc<Value>>> = RwLock::new(None);

/// The settings as last read; `Value::Null` without a readable file. Reads
/// the disk only on the very first call.
pub fn current() -> Arc<Value> {
    #[cfg(test)]
    if let Some(v) = TEST.with_borrow(Clone::clone) {
        return v;
    }
    if let Some(v) = CACHE.read().unwrap_or_else(PoisonError::into_inner).as_ref() {
        return v.clone();
    }
    reload()
}

/// Reads the file again. Off the UI thread, but for the first read.
pub fn reload() -> Arc<Value> {
    // One read at a time: the last one to store is the last one that read.
    static READING: Mutex<()> = Mutex::new(());
    let _one = READING.lock().unwrap_or_else(PoisonError::into_inner);
    let there = lume_settings_core::store::default_path().exists();
    let last = CACHE.read().unwrap_or_else(PoisonError::into_inner).clone();
    let fresh = kept(lume_shell_core::shell::settings(), there, last);
    *CACHE.write().unwrap_or_else(PoisonError::into_inner) = Some(fresh.clone());
    fresh
}

/// A file that is there and does not read now (half written by hand) says
/// nothing: what it last said stands, or the bar would leave its display.
fn kept(read: Option<Value>, there: bool, last: Option<Arc<Value>>) -> Arc<Value> {
    match (read, last) {
        (Some(read), _) => Arc::new(read),
        (None, Some(last)) if there => last,
        (None, _) => Arc::default(),
    }
}

#[cfg(test)]
thread_local! {
    static TEST: std::cell::RefCell<Option<Arc<Value>>> = const { std::cell::RefCell::new(None) };
}

/// The settings of this test alone.
#[cfg(test)]
pub fn set_test(value: Option<Value>) {
    TEST.set(value.map(Arc::new));
}

/// A switch, `default` when the key is missing or no boolean.
pub fn flag(key: &str, default: bool) -> bool {
    current().get(key).and_then(Value::as_bool).unwrap_or(default)
}

/// A text, None when missing or empty.
pub fn text(key: &str) -> Option<String> {
    current().get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_does_not_read_now_changes_nothing() {
        let main = |name: &str| serde_json::json!({ "primary_display": name });
        let last = || Some(Arc::new(main("DP-2")));
        assert_eq!(*kept(None, true, last()), main("DP-2"), "half written");
        assert_eq!(*kept(Some(main("eDP-1")), true, last()), main("eDP-1"));
        assert_eq!(*kept(None, false, last()), Value::Null, "taken away: the defaults");
        assert_eq!(*kept(None, true, None), Value::Null);
    }
}
