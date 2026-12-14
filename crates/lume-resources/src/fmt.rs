//! Number formatting and severity thresholds (port of `modules/resources/Fmt.js`
//! and `common/Theme.qml::level`).

pub const GIB: u64 = 1_073_741_824;
pub const MIB: u64 = 1_048_576;

/// Formats byte counts: `"3.4 GiB"`, `"12 GiB"`, `"754 MiB"`, `"<1 MiB"`, `"0"`.
pub fn bytes(b: u64) -> String {
    if b >= 10 * GIB {
        format!("{} GiB", (b as f64 / GIB as f64).round() as u64)
    } else if b >= GIB {
        format!("{:.1} GiB", b as f64 / GIB as f64)
    } else if b >= MIB {
        format!("{} MiB", (b as f64 / MIB as f64).round() as u64)
    } else if b > 0 {
        "<1 MiB".to_string()
    } else {
        "0".to_string()
    }
}

/// Formats a whole-machine share (`0..1`): `"0%"`, `"0.4%"`, `"12%"`.
pub fn pct(f: f64) -> String {
    let v = if f.is_finite() { f.max(0.0) * 100.0 } else { 0.0 };
    if v < 0.05 {
        "0%".to_string()
    } else if v < 10.0 {
        format!("{v:.1}%")
    } else {
        format!("{}%", v.round() as u64)
    }
}

/// Formats a frequency in MHz as GHz with two decimals (`"3.15 GHz"`).
pub fn ghz(mhz: u32) -> String {
    format!("{:.2} GHz", f64::from(mhz) / 1000.0)
}

/// Formats power in watts: `"4.2 W"`, `"14 W"`.
pub fn watts(w: f64) -> String {
    let w = if w.is_finite() { w.max(0.0) } else { 0.0 };
    if w < 10.0 {
        format!("{w:.1} W")
    } else {
        format!("{} W", w.round() as u64)
    }
}

/// Simple English count + singular/plural noun (`"1 app"`, `"3 apps"`).
pub fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Maps a value against ascending `[mid, high, critical]` thresholds into
/// severity levels `0..=3` (`common/Theme.qml::level`).
pub fn level(value: f64, t: [f64; 3]) -> u8 {
    if !value.is_finite() {
        return 0;
    }
    if value >= t[2] {
        3
    } else if value >= t[1] {
        2
    } else if value >= t[0] {
        1
    } else {
        0
    }
}

/// Truncates `s` to `max_chars` characters, ending with `"…"` when trimmed
/// (mirrors `ResourcesView.qml` search empty-state truncation at 28 chars).
pub fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_like_qml() {
        assert_eq!(bytes(0), "0");
        assert_eq!(bytes(512), "<1 MiB");
        assert_eq!(bytes(MIB - 1), "<1 MiB");
        assert_eq!(bytes(MIB), "1 MiB");
        assert_eq!(bytes(754 * MIB), "754 MiB");
        assert_eq!(bytes(GIB), "1.0 GiB");
        assert_eq!(bytes((3.4 * GIB as f64) as u64), "3.4 GiB");
        assert_eq!(bytes(10 * GIB), "10 GiB");
        assert_eq!(bytes((15.6 * GIB as f64) as u64), "16 GiB");
    }

    #[test]
    fn formats_pct_ghz_watts_plural() {
        assert_eq!(pct(0.0), "0%");
        assert_eq!(pct(0.0004), "0%");
        assert_eq!(pct(0.004), "0.4%");
        assert_eq!(pct(0.0994), "9.9%");
        assert_eq!(pct(0.10), "10%");
        assert_eq!(pct(0.1842), "18%");
        assert_eq!(pct(f64::NAN), "0%");

        assert_eq!(ghz(0), "0.00 GHz");
        assert_eq!(ghz(3150), "3.15 GHz");

        assert_eq!(watts(0.0), "0.0 W");
        assert_eq!(watts(4.25), "4.2 W");
        assert_eq!(watts(9.94), "9.9 W");
        assert_eq!(watts(14.32), "14 W");

        assert_eq!(plural(0, "app", "apps"), "0 apps");
        assert_eq!(plural(1, "app", "apps"), "1 app");
        assert_eq!(plural(2, "process", "processes"), "2 processes");
    }

    #[test]
    fn maps_severity_levels() {
        let t = [40.0, 70.0, 90.0];
        assert_eq!(level(0.0, t), 0);
        assert_eq!(level(39.9, t), 0);
        assert_eq!(level(40.0, t), 1);
        assert_eq!(level(69.9, t), 1);
        assert_eq!(level(70.0, t), 2);
        assert_eq!(level(89.9, t), 2);
        assert_eq!(level(90.0, t), 3);
        assert_eq!(level(f64::NAN, t), 0);
    }

    #[test]
    fn truncates_long_queries() {
        assert_eq!(truncate_ellipsis("short", 28), "short");
        let exact = "a".repeat(28);
        assert_eq!(truncate_ellipsis(&exact, 28), exact);
        let long = "a".repeat(30);
        assert_eq!(truncate_ellipsis(&long, 28), format!("{}…", "a".repeat(27)));
    }
}
