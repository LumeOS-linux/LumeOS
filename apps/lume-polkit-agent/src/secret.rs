// SPDX-License-Identifier: GPL-3.0-only

//! What the user types: wiped when dropped, never printed.

use zeroize::{Zeroize, Zeroizing};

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
    fn line_breaks_never_reach_the_helper() {
        assert_eq!(Secret::new("pw\n".into()).as_str(), "pw");
        assert_eq!(Secret::new("a\r\nb".into()).as_str(), "ab");
        assert_eq!(Secret::new("plain".into()).as_str(), "plain");
    }
}
