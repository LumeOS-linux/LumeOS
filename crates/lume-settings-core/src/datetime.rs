//! Date & Time service (DateTimePage.qml): reads and writes timezone and NTP
//! via `timedatectl` (with `/etc/localtime` fallback for reading timezone) and
//! clock display flags via `gsettings` (`org.gnome.desktop.interface`).

use std::process::{Command, Stdio};

const GSETTINGS_SCHEMA: &str = "org.gnome.desktop.interface";

/// Common IANA timezones in the exact order of `DateTimePage.qml`.
pub const COMMON_TIMEZONES: &[&str] = &[
    "America/New_York",
    "America/Chicago",
    "America/Denver",
    "America/Los_Angeles",
    "America/Toronto",
    "America/Vancouver",
    "America/Halifax",
    "America/Mexico_City",
    "America/Bogota",
    "America/Lima",
    "America/Santiago",
    "America/Sao_Paulo",
    "America/Buenos_Aires",
    "America/Recife",
    "Europe/London",
    "Europe/Dublin",
    "Europe/Lisbon",
    "Europe/Paris",
    "Europe/Berlin",
    "Europe/Madrid",
    "Europe/Rome",
    "Europe/Amsterdam",
    "Europe/Brussels",
    "Europe/Zurich",
    "Europe/Vienna",
    "Europe/Stockholm",
    "Europe/Oslo",
    "Europe/Copenhagen",
    "Europe/Helsinki",
    "Europe/Warsaw",
    "Europe/Athens",
    "Europe/Istanbul",
    "Europe/Moscow",
    "Asia/Tokyo",
    "Asia/Seoul",
    "Asia/Shanghai",
    "Asia/Hong_Kong",
    "Asia/Taipei",
    "Asia/Singapore",
    "Asia/Bangkok",
    "Asia/Kolkata",
    "Asia/Dubai",
    "Asia/Tehran",
    "Asia/Jerusalem",
    "Australia/Sydney",
    "Australia/Melbourne",
    "Australia/Perth",
    "Pacific/Auckland",
    "Pacific/Honolulu",
    "UTC",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DateTimeState {
    pub timezone: String,
    pub ntp_enabled: bool,
    pub format_24h: bool,
    pub show_seconds: bool,
    pub show_date: bool,
    pub show_weekday: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClockFormat {
    pub format_24h: bool,
    pub show_seconds: bool,
    pub show_date: bool,
    pub show_weekday: bool,
}

pub fn common_timezones() -> Vec<String> {
    COMMON_TIMEZONES.iter().map(|&z| z.to_string()).collect()
}

/// Prepends `tz` to `list` when non-empty and not already present.
pub fn ensure_timezone(list: &mut Vec<String>, tz: &str) {
    let tz = tz.trim();
    if !tz.is_empty() && !list.iter().any(|z| z == tz) {
        list.insert(0, tz.to_string());
    }
}

/// Parses `timedatectl show -p Timezone -p NTP` output.
pub fn parse_timedatectl(raw: &str) -> (String, bool) {
    let mut timezone = String::new();
    let mut ntp = false;
    for line in raw.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "Timezone" => timezone = v.to_string(),
            "NTP" => ntp = v == "yes",
            _ => {}
        }
    }
    (timezone, ntp)
}

/// Extracts an IANA zone name from a `/etc/localtime` symlink target.
pub fn parse_localtime_target(target: &str) -> Option<String> {
    let (_, rest) = target.split_once("zoneinfo/")?;
    let rest = rest.strip_prefix("posix/").or_else(|| rest.strip_prefix("right/")).unwrap_or(rest);
    let tz = rest.trim().trim_matches('/');
    (!tz.is_empty()).then(|| tz.to_string())
}

/// Parses clock keys from `gsettings list-recursively org.gnome.desktop.interface`.
pub fn parse_gsettings_clock(raw: &str) -> ClockFormat {
    let mut out = ClockFormat::default();
    for line in raw.lines() {
        let mut parts = line.splitn(3, ' ');
        let (Some(schema), Some(key), Some(val)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if schema != GSETTINGS_SCHEMA {
            continue;
        }
        let val = val.trim();
        match key {
            "clock-format" => out.format_24h = val.trim_matches('\'').trim() == "24h",
            "clock-show-seconds" => out.show_seconds = val == "true",
            "clock-show-date" => out.show_date = val == "true",
            "clock-show-weekday" => out.show_weekday = val == "true",
            _ => {}
        }
    }
    out
}

fn read_timezone_from_etc() -> Option<String> {
    if let Ok(target) = std::fs::read_link("/etc/localtime")
        && let Some(tz) = parse_localtime_target(&target.to_string_lossy())
    {
        return Some(tz);
    }
    std::fs::read_to_string("/etc/timezone")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn run_output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).stdin(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn run_status(cmd: &str, args: &[&str]) -> Result<(), String> {
    let out = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{cmd}: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if stderr.is_empty() {
        Err(format!("{cmd} exited with {}", out.status))
    } else {
        Err(format!("{cmd}: {stderr}"))
    }
}

/// Reads timezone, NTP and GNOME clock flags once.
pub fn read() -> DateTimeState {
    let (mut timezone, ntp_enabled) = run_output("timedatectl", &["show", "-p", "Timezone", "-p", "NTP"])
        .map(|raw| parse_timedatectl(&raw))
        .unwrap_or_default();
    if timezone.is_empty()
        && let Some(tz) = read_timezone_from_etc()
    {
        timezone = tz;
    }
    let clock = run_output("gsettings", &["list-recursively", GSETTINGS_SCHEMA])
        .map(|raw| parse_gsettings_clock(&raw))
        .unwrap_or_default();
    DateTimeState {
        timezone,
        ntp_enabled,
        format_24h: clock.format_24h,
        show_seconds: clock.show_seconds,
        show_date: clock.show_date,
        show_weekday: clock.show_weekday,
    }
}

pub fn set_timezone(zone: &str) -> Result<(), String> {
    let zone = zone.trim();
    if zone.is_empty() {
        return Err("empty timezone".into());
    }
    run_status("timedatectl", &["set-timezone", zone])
}

pub fn set_ntp(enabled: bool) -> Result<(), String> {
    run_status("timedatectl", &["set-ntp", if enabled { "true" } else { "false" }])
}

fn set_gsetting(key: &str, value: &str) -> Result<(), String> {
    run_status("gsettings", &["set", GSETTINGS_SCHEMA, key, value])
}

pub fn set_clock_format(format_24h: bool) -> Result<(), String> {
    set_gsetting("clock-format", if format_24h { "24h" } else { "12h" })
}

pub fn set_clock_show_seconds(on: bool) -> Result<(), String> {
    set_gsetting("clock-show-seconds", if on { "true" } else { "false" })
}

pub fn set_clock_show_date(on: bool) -> Result<(), String> {
    set_gsetting("clock-show-date", if on { "true" } else { "false" })
}

pub fn set_clock_show_weekday(on: bool) -> Result<(), String> {
    set_gsetting("clock-show-weekday", if on { "true" } else { "false" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timedatectl_output() {
        let raw = "Timezone=America/Sao_Paulo\nNTP=yes\n";
        assert_eq!(parse_timedatectl(raw), ("America/Sao_Paulo".into(), true));

        let raw = "Timezone=UTC\nNTP=no\n";
        assert_eq!(parse_timedatectl(raw), ("UTC".into(), false));

        assert_eq!(parse_timedatectl(""), (String::new(), false));
    }

    #[test]
    fn localtime_symlink() {
        assert_eq!(
            parse_localtime_target("/usr/share/zoneinfo/America/Sao_Paulo"),
            Some("America/Sao_Paulo".into())
        );
        assert_eq!(
            parse_localtime_target("../usr/share/zoneinfo/posix/Europe/Berlin"),
            Some("Europe/Berlin".into())
        );
        assert_eq!(parse_localtime_target("/usr/share/zoneinfo/UTC"), Some("UTC".into()));
        assert_eq!(parse_localtime_target("/etc/something"), None);
    }

    #[test]
    fn gsettings_clock_flags() {
        let raw = "\
org.gnome.desktop.interface accent-color 'blue'
org.gnome.desktop.interface clock-format '24h'
org.gnome.desktop.interface clock-show-date true
org.gnome.desktop.interface clock-show-seconds false
org.gnome.desktop.interface clock-show-weekday true
org.other.schema clock-show-seconds true
";
        assert_eq!(
            parse_gsettings_clock(raw),
            ClockFormat {
                format_24h: true,
                show_seconds: false,
                show_date: true,
                show_weekday: true,
            }
        );

        let raw_12h = "org.gnome.desktop.interface clock-format '12h'\n";
        assert_eq!(parse_gsettings_clock(raw_12h), ClockFormat::default());
    }

    #[test]
    fn timezone_list_prepends_unknown_only_once() {
        let mut list = common_timezones();
        let initial_len = list.len();
        ensure_timezone(&mut list, "America/Sao_Paulo");
        assert_eq!(list.len(), initial_len);

        ensure_timezone(&mut list, "Africa/Cairo");
        assert_eq!(list.len(), initial_len + 1);
        assert_eq!(list[0], "Africa/Cairo");

        ensure_timezone(&mut list, "Africa/Cairo");
        assert_eq!(list.len(), initial_len + 1);

        ensure_timezone(&mut list, "   ");
        assert_eq!(list.len(), initial_len + 1);
    }
}
