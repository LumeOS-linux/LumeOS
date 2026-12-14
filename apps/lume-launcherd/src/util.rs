//! String helpers shared by every mode. They mirror, one to one, the JS the
//! launcher used inside the shell (modules/popouts/Launcher.qml), so a query
//! ranks the same here as it did there.

use std::cmp::Ordering;
use unicode_normalization::UnicodeNormalization;

/// Case- and accent-insensitive form: lowercase, NFD, combining marks dropped.
pub fn fold(s: &str) -> String {
    s.to_lowercase()
        .nfd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect()
}

/// Words of a FOLDED string: anything but a-z / 0-9 separates them.
pub fn words(folded: &str) -> impl Iterator<Item = &str> {
    folded
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|w| !w.is_empty())
}

/// `q` starts a word of `s` other than the first ("code" in "visual studio code").
pub fn word_starts(folded: &str, q: &str) -> bool {
    words(folded).skip(1).any(|w| w.starts_with(q))
}

/// "visual studio code" -> "vsc".
pub fn initials(folded: &str) -> String {
    words(folded).filter_map(|w| w.chars().next()).collect()
}

/// `t` is a subsequence of `s`: the letters in order, gaps allowed.
pub fn subseq(t: &str, s: &str) -> bool {
    let mut want = t.chars();
    let mut next = want.next();
    for c in s.chars() {
        match next {
            None => return true,
            Some(n) if n == c => next = want.next(),
            _ => {}
        }
    }
    next.is_none()
}

/// Frequency boost added to a relevance score: log-shaped and capped, so the
/// first opens count the most and a favourite cannot bury an exact hit.
pub fn freq_boost(w: f64) -> f64 {
    if w > 0.0 {
        (30.0 * (1.0 + w).log2()).min(80.0)
    } else {
        0.0
    }
}

/// Name order for ties and for the A-Z listing: case and accents first
/// ignored, then compared as written (close to JS localeCompare).
pub fn collate(a: &str, b: &str) -> Ordering {
    fold(a).cmp(&fold(b)).then_with(|| a.cmp(b))
}

pub fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

pub fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_case_and_accents() {
        assert_eq!(fold("Relatório ÇÃO"), "relatorio cao");
    }

    #[test]
    fn word_tiers() {
        let n = fold("Visual Studio Code");
        assert!(word_starts(&n, "code"));
        assert!(!word_starts(&n, "visual"));
        assert_eq!(initials(&n), "vsc");
        assert!(subseq("msg", "messages"));
        assert!(!subseq("gsm", "messages"));
    }

    #[test]
    fn boost_shape() {
        assert_eq!(freq_boost(0.0), 0.0);
        assert!((freq_boost(1.0) - 30.0).abs() < 1e-9);
        assert_eq!(freq_boost(1000.0), 80.0);
    }
}
