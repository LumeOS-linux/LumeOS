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
    let fresh = Arc::new(lume_shell_core::shell::settings().unwrap_or_default());
    *CACHE.write().unwrap_or_else(PoisonError::into_inner) = Some(fresh.clone());
    fresh
}

/// A switch, `default` when the key is missing or no boolean.
pub fn flag(key: &str, default: bool) -> bool {
    current().get(key).and_then(Value::as_bool).unwrap_or(default)
}

/// A text, None when missing or empty.
pub fn text(key: &str) -> Option<String> {
    current().get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}
