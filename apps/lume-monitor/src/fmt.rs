//! Numbers as the table and the cards show them.

/// What cannot be read is a dash, never a zero.
pub const NONE: &str = "—";

pub fn or_none<T>(value: Option<T>, show: impl FnOnce(T) -> String) -> String {
    value.map_or_else(|| NONE.into(), show)
}

/// `512 KB`, `1.25 GB`: three figures, in powers of 1024.
pub fn bytes(value: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    let mut v = value as f64 / 1024.0;
    let mut unit = 0;
    while v >= 999.5 && unit + 1 < UNITS.len() {
        v /= 1024.0;
        unit += 1;
    }
    let digits = match v {
        _ if unit == 0 || v >= 99.95 => 0,
        _ if v < 9.995 && unit > 1 => 2,
        _ => 1,
    };
    format!("{v:.digits$} {}", UNITS[unit])
}

pub fn rate(value: f64) -> String {
    format!("{}/s", bytes(value.max(0.0) as u64))
}

pub fn tenth(value: f32) -> String {
    format!("{value:.1}")
}

pub fn percent(value: f32) -> String {
    format!("{value:.1} %")
}

/// `12,345`.
pub fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// `0:03.42`, `12:03.42`, `3:12:03`.
pub fn time(seconds: f64) -> String {
    let hundredths = (seconds.max(0.0) * 100.0).round() as u64;
    let (h, m, s) = (hundredths / 360_000, hundredths / 6000 % 60, hundredths / 100 % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}.{:02}", hundredths % 100) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_have_three_figures() {
        for (v, s) in [
            (0, "0 KB"),
            (1536, "2 KB"),
            (999 << 10, "999 KB"),
            (1023 << 10, "1.0 MB"),
            (250 << 20, "250 MB"),
            (5 << 30, "5.00 GB"),
            (56 << 30, "56.0 GB"),
            (3 << 40, "3.00 TB"),
        ] {
            assert_eq!(bytes(v), s);
        }
    }

    #[test]
    fn times_and_counts() {
        assert_eq!([0.0, 3.419, 723.42, 11523.0].map(time), ["0:00.00", "0:03.42", "12:03.42", "3:12:03"]);
        assert_eq!(time(59.999), "1:00.00");
        assert_eq!([0, 999, 1000, 1234567].map(count), ["0", "999", "1,000", "1,234,567"]);
    }
}
