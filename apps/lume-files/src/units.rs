// SPDX-License-Identifier: GPL-3.0-only
//! Sizes as Nautilus shows them: GLib's `g_format_size` (SI units, one
//! decimal) with the decimal separator of the numeric locale (LC_ALL, then
//! LC_NUMERIC, then LANG), the way `printf` writes it there.

use std::sync::OnceLock;

/// Of those, the ones that group the thousands with a space, not a point.
const SPACED: &[&str] = &[
    "fr", "ru", "pl", "cs", "sk", "sv", "fi", "nb", "nn", "no", "hu", "uk", "bg", "lt", "lv", "et", "kk",
];

/// Languages whose numbers take a decimal comma.
const COMMA: &[&str] = &[
    "pt", "de", "fr", "es", "it", "nl", "ru", "pl", "cs", "sk", "sv", "da", "fi", "nb", "nn", "no", "tr", "id",
    "ro", "hu", "el", "uk", "bg", "hr", "sl", "sr", "lt", "lv", "et", "ca", "gl", "eu", "is", "vi", "az", "kk",
];

/// The language of the numeric locale, read once.
fn numeric_lang() -> &'static str {
    static LANG: OnceLock<String> = OnceLock::new();
    LANG.get_or_init(|| {
        let locale = ["LC_ALL", "LC_NUMERIC", "LANG"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty())
            .unwrap_or_default();
        locale.split(['_', '.', '@']).next().unwrap_or("").to_string()
    })
}

fn decimal_comma() -> bool {
    COMMA.contains(&numeric_lang())
}

/// A whole number with its thousands apart: "4.012" where "7,7 kB" has a
/// comma, "4,012" where it is "7.7 kB".
pub fn whole(n: u64) -> String {
    whole_in(n, numeric_lang())
}

fn whole_in(n: u64, lang: &str) -> String {
    let apart = if SPACED.contains(&lang) {
        '\u{a0}'
    } else if COMMA.contains(&lang) {
        '.'
    } else {
        ','
    };
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(apart);
        }
        out.push(ch);
    }
    out
}

/// `g_format_size(bytes)`: "1 byte", "596 bytes", "7,7 kB", "33,4 MB".
pub fn size(bytes: u64) -> String {
    size_with(bytes, decimal_comma())
}

fn size_with(bytes: u64, comma: bool) -> String {
    const UNITS: [&str; 6] = ["kB", "MB", "GB", "TB", "PB", "EB"];
    if bytes < 1000 {
        return if bytes == 1 { "1 byte".into() } else { format!("{bytes} bytes") };
    }
    let mut unit = 1000.0_f64;
    let mut name = UNITS[0];
    for (i, u) in UNITS.iter().enumerate() {
        name = u;
        if (bytes as f64) < unit * 1000.0 || i == UNITS.len() - 1 {
            break;
        }
        unit *= 1000.0;
    }
    let text = format!("{:.1} {name}", bytes as f64 / unit);
    if comma { text.replacen('.', ",", 1) } else { text }
}

#[cfg(test)]
mod tests {
    use super::{size_with, whole_in};

    #[test]
    fn thousands_are_never_apart_as_decimals_are() {
        assert_eq!(["pt", "en", "fr", ""].map(|l| whole_in(4012, l)), ["4.012", "4,012", "4\u{a0}012", "4,012"]);
        assert_eq!([0, 999, 1000, 1_423_104].map(|n| whole_in(n, "pt")), ["0", "999", "1.000", "1.423.104"]);
    }

    #[test]
    fn sizes_as_g_format_size() {
        assert_eq!(size_with(0, true), "0 bytes");
        assert_eq!(size_with(1, true), "1 byte");
        assert_eq!(size_with(596, true), "596 bytes");
        assert_eq!(size_with(999, false), "999 bytes");
        assert_eq!(size_with(1000, true), "1,0 kB");
        assert_eq!(size_with(7_700, true), "7,7 kB");
        assert_eq!(size_with(33_400_000, true), "33,4 MB");
        assert_eq!(size_with(33_400_000, false), "33.4 MB");
        assert_eq!(size_with(999_999, false), "1000.0 kB");
        assert_eq!(size_with(2_500_000_000, false), "2.5 GB");
    }
}
