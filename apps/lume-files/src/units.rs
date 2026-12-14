// SPDX-License-Identifier: GPL-3.0-only
//! Sizes as Nautilus shows them: GLib's `g_format_size` (SI units, one
//! decimal) with the decimal separator of the numeric locale (LC_ALL, then
//! LC_NUMERIC, then LANG), the way `printf` writes it there.

use std::sync::OnceLock;

/// Languages whose numbers take a decimal comma.
const COMMA: &[&str] = &[
    "pt", "de", "fr", "es", "it", "nl", "ru", "pl", "cs", "sk", "sv", "da", "fi", "nb", "nn", "no", "tr", "id",
    "ro", "hu", "el", "uk", "bg", "hr", "sl", "sr", "lt", "lv", "et", "ca", "gl", "eu", "is", "vi", "az", "kk",
];

fn decimal_comma() -> bool {
    static COMMA_LOCALE: OnceLock<bool> = OnceLock::new();
    *COMMA_LOCALE.get_or_init(|| {
        let locale = ["LC_ALL", "LC_NUMERIC", "LANG"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty())
            .unwrap_or_default();
        let lang = locale.split(['_', '.', '@']).next().unwrap_or("");
        COMMA.contains(&lang)
    })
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
    use super::size_with;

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
