// SPDX-License-Identifier: GPL-3.0-only

//! What the user types: wiped when dropped, never printed.

use zeroize::{Zeroize, Zeroizing};

/// The room of the dialog's field, in bytes (a password longer than this is
/// cut there).
pub const FIELD_BYTES: usize = 1024;

/// A response to the helper's prompt (a password, almost always). Its bytes
/// are overwritten when it is dropped, and `Debug` never shows them, so it can
/// travel in messages that are logged.
#[derive(Clone, Default)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Takes `typed` over. The helper reads one line, so a line break (a paste
    /// with a trailing newline) is dropped rather than sent: it would end the
    /// response early and leave the rest for the next prompt.
    pub fn new(mut typed: String) -> Secret {
        if typed.contains(['\n', '\r']) {
            let kept: String = typed
                .chars()
                .filter(|c| !matches!(c, '\n' | '\r'))
                .collect();
            typed.zeroize();
            return Secret(Zeroizing::new(kept));
        }
        Secret(Zeroizing::new(typed))
    }

    /// An empty field to type into: its buffer is allocated once with room
    /// for [`FIELD_BYTES`] and never grows, so typing leaves no copies behind
    /// in reallocated (and freed, unzeroed) buffers.
    pub fn field() -> Secret {
        Secret(Zeroizing::new(String::with_capacity(FIELD_BYTES)))
    }

    /// Appends what a key (or a paste) typed, without line breaks or other
    /// control characters. Nothing is added past the buffer's capacity (the
    /// rest of a too long paste is dropped whole): false then.
    pub fn push_str(&mut self, typed: &str) -> bool {
        let extra = typed
            .chars()
            .filter(|c| !c.is_control())
            .map(char::len_utf8)
            .sum::<usize>();
        if self.0.len() + extra > self.0.capacity() {
            return false;
        }
        for c in typed.chars().filter(|c| !c.is_control()) {
            self.0.push(c);
        }
        true
    }

    /// Deletes the last character, overwriting its bytes.
    pub fn pop(&mut self) {
        let Some(c) = self.0.chars().next_back() else {
            return;
        };
        let keep = self.0.len() - c.len_utf8();
        // SAFETY: zero bytes are valid UTF-8 and `keep` is a char boundary,
        // so the string stays valid while the tail is overwritten and cut.
        let bytes = unsafe { self.0.as_mut_vec() };
        bytes[keep..].zeroize();
        bytes.truncate(keep);
    }

    /// The number of characters (the bullets the field shows).
    pub fn chars(&self) -> usize {
        self.0.chars().count()
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Overwrites the bytes and leaves it empty (`String::clear` keeps them).
    pub fn wipe(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_printed() {
        let s = Secret::new("hunter2".into());
        assert!(!format!("{s:?}").contains("hunter2"));
        assert!(!format!("{:?}", Some(s)).contains("hunter2"));
    }

    #[test]
    fn wipe_overwrites_the_bytes() {
        let mut s = Secret::new(String::with_capacity(32));
        s.0.push_str("hunter2");
        let at = s.0.as_ptr();
        s.wipe();
        assert!(s.is_empty());
        // Same allocation (capacity kept): the bytes are zero, not just cut off.
        assert!(
            unsafe { std::slice::from_raw_parts(at, 7) }
                .iter()
                .all(|&b| b == 0)
        );
    }

    #[test]
    fn the_field_never_reallocates_and_zeroes_what_is_erased() {
        let mut s = Secret::field();
        let at = s.0.as_ptr();
        for _ in 0..FIELD_BYTES {
            assert!(s.push_str("x"));
        }
        assert!(!s.push_str("y"), "full: nothing more goes in");
        assert_eq!(s.0.as_ptr(), at, "same buffer all along");
        let mut t = Secret::field();
        assert!(t.push_str("pá\u{7}ss"));
        assert_eq!(t.as_str(), "páss");
        assert_eq!(t.chars(), 4);
        let base = t.0.as_ptr();
        t.pop();
        t.pop();
        assert_eq!(t.as_str(), "pá");
        // The erased bytes (two "s") are zero in the same buffer.
        assert!(
            unsafe { std::slice::from_raw_parts(base.add(3), 2) }
                .iter()
                .all(|&b| b == 0)
        );
        t.pop();
        assert_eq!(t.as_str(), "p");
        assert!(
            unsafe { std::slice::from_raw_parts(base.add(1), 2) }
                .iter()
                .all(|&b| b == 0)
        );
        t.pop();
        t.pop();
        assert!(t.is_empty());
    }

    #[test]
    fn line_breaks_never_reach_the_helper() {
        assert_eq!(Secret::new("pw\n".into()).as_str(), "pw");
        assert_eq!(Secret::new("a\r\nb".into()).as_str(), "ab");
        assert_eq!(Secret::new("plain".into()).as_str(), "plain");
    }
}
