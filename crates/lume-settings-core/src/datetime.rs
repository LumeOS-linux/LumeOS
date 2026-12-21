//! Date & Time service (DateTimePage.qml): reads and writes timezone and NTP
//! via `timedatectl` (with `/etc/localtime` fallback for reading timezone) and
//! topbar clock display flags via `~/.config/lumeos/settings.json` (the live
//! store `lume-bar` watches), mirrored to `gsettings`
//! (`org.gnome.desktop.interface`) for GTK/GNOME apps.

use std::process::{Command, Stdio};

use serde_json::Value;

use crate::store;

const GSETTINGS_SCHEMA: &str = "org.gnome.desktop.interface";

/// `settings.json` keys read live by `lume-bar` and shared with Settings > Desktop.
pub const KEY_FORMAT_24H: &str = "topbar_clock_24h";
pub const KEY_SHOW_SECONDS: &str = "topbar_clock_seconds";
pub const KEY_SHOW_DATE: &str = "topbar_clock_date";
pub const KEY_SHOW_WEEKDAY: &str = "topbar_clock_weekday";

pub const DEFAULT_FORMAT_24H: bool = true;
pub const DEFAULT_SHOW_SECONDS: bool = false;
pub const DEFAULT_SHOW_DATE: bool = true;
pub const DEFAULT_SHOW_WEEKDAY: bool = true;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DateTimeState {
    pub timezone: String,
    pub ntp_enabled: bool,
    pub format_24h: bool,
    pub show_seconds: bool,
    pub show_date: bool,
    pub show_weekday: bool,
}

impl Default for DateTimeState {
    fn default() -> Self {
        let clock = ClockFormat::default();
        Self {
            timezone: String::new(),
            ntp_enabled: false,
            format_24h: clock.format_24h,
            show_seconds: clock.show_seconds,
            show_date: clock.show_date,
            show_weekday: clock.show_weekday,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockFormat {
    pub format_24h: bool,
    pub show_seconds: bool,
    pub show_date: bool,
    pub show_weekday: bool,
}

impl Default for ClockFormat {
    fn default() -> Self {
        Self {
            format_24h: DEFAULT_FORMAT_24H,
            show_seconds: DEFAULT_SHOW_SECONDS,
            show_date: DEFAULT_SHOW_DATE,
            show_weekday: DEFAULT_SHOW_WEEKDAY,
        }
    }
}

impl ClockFormat {
    /// Resolves clock flags from a `settings.json` JSON value (`Value::Null`
    /// when missing/unreadable). Never falls back to `gsettings`, so the bar
    /// and Settings always agree. When `topbar_clock_weekday` is absent it
    /// inherits `topbar_clock_date`.
    pub fn from_json(v: &Value) -> Self {
        let flag = |k: &str, d: bool| v.get(k).and_then(Value::as_bool).unwrap_or(d);
        let show_date = flag(KEY_SHOW_DATE, DEFAULT_SHOW_DATE);
        Self {
            format_24h: flag(KEY_FORMAT_24H, DEFAULT_FORMAT_24H),
            show_seconds: flag(KEY_SHOW_SECONDS, DEFAULT_SHOW_SECONDS),
            show_date,
            show_weekday: flag(KEY_SHOW_WEEKDAY, show_date),
        }
    }

    /// Resolves clock flags from a `settings.json` [`store::Store`] with the
    /// exact same rules as [`ClockFormat::from_json`].
    pub fn from_store(settings: &store::Store) -> Self {
        let show_date = settings.bool(KEY_SHOW_DATE, DEFAULT_SHOW_DATE);
        Self {
            format_24h: settings.bool(KEY_FORMAT_24H, DEFAULT_FORMAT_24H),
            show_seconds: settings.bool(KEY_SHOW_SECONDS, DEFAULT_SHOW_SECONDS),
            show_date,
            show_weekday: settings.bool(KEY_SHOW_WEEKDAY, show_date),
        }
    }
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

/// Reads system timezone and NTP status once via `timedatectl` (with
/// `/etc/localtime` fallback for timezone).
pub fn read_system_time() -> (String, bool) {
    let (mut timezone, ntp_enabled) = run_output("timedatectl", &["show", "-p", "Timezone", "-p", "NTP"])
        .map(|raw| parse_timedatectl(&raw))
        .unwrap_or_default();
    if timezone.is_empty()
        && let Some(tz) = read_timezone_from_etc()
    {
        timezone = tz;
    }
    (timezone, ntp_enabled)
}

/// Reads timezone, NTP and clock display flags once (`settings.json` +
/// `DEFAULT_*`, never falling back to `gsettings`).
pub fn read() -> DateTimeState {
    let (timezone, ntp_enabled) = read_system_time();
    let st = store::Store::open(store::default_path());
    let clock = ClockFormat::from_store(&st);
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

/// Best-effort mirror of a topbar clock setting to GNOME's `gsettings` schema
/// so GTK/GNOME apps stay in sync with `settings.json`.
pub fn mirror_clock_gsetting(settings_key: &str, on: bool) {
    let (gkey, val) = match settings_key {
        KEY_FORMAT_24H => ("clock-format", if on { "24h" } else { "12h" }),
        KEY_SHOW_SECONDS => ("clock-show-seconds", if on { "true" } else { "false" }),
        KEY_SHOW_DATE => ("clock-show-date", if on { "true" } else { "false" }),
        KEY_SHOW_WEEKDAY => ("clock-show-weekday", if on { "true" } else { "false" }),
        _ => return,
    };
    if let Err(e) = set_gsetting(gkey, val) {
        log::debug!("datetime: gsettings mirror ({gkey}={val}): {e}");
    }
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
    fn clock_format_uses_settings_json_only_and_inherits_weekday_from_date() {
        let dir = std::env::temp_dir().join(format!("lume-datetime-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Missing all 4 keys (fresh account / en_US): Store and JSON agree on DEFAULT_*.
        let empty = dir.join("empty.json");
        std::fs::write(&empty, "{}").unwrap();
        let st_empty = store::Store::open(&empty);
        let v_empty: Value = serde_json::from_str("{}").unwrap();
        assert_eq!(ClockFormat::from_store(&st_empty), ClockFormat::default());
        assert_eq!(ClockFormat::from_json(&v_empty), ClockFormat::default());
        assert_eq!(ClockFormat::from_json(&Value::Null), ClockFormat::default());

        // 2. A3: topbar_clock_date=false with topbar_clock_weekday absent keeps weekday off too.
        let date_off = dir.join("date-off.json");
        std::fs::write(&date_off, r#"{"topbar_clock_date":false}"#).unwrap();
        let st_date_off = store::Store::open(&date_off);
        let v_date_off: Value = serde_json::from_str(r#"{"topbar_clock_date":false}"#).unwrap();
        let expected_off = ClockFormat {
            format_24h: true,
            show_seconds: false,
            show_date: false,
            show_weekday: false,
        };
        assert_eq!(ClockFormat::from_store(&st_date_off), expected_off);
        assert_eq!(ClockFormat::from_json(&v_date_off), expected_off);

        // 3. Explicit topbar_clock_weekday=true overrides inherited date=false.
        let wd_only = dir.join("wd-only.json");
        let raw_wd = r#"{"topbar_clock_date":false,"topbar_clock_weekday":true,"topbar_clock_24h":false,"topbar_clock_seconds":true}"#;
        std::fs::write(&wd_only, raw_wd).unwrap();
        let st_wd = store::Store::open(&wd_only);
        let v_wd: Value = serde_json::from_str(raw_wd).unwrap();
        let expected_wd = ClockFormat {
            format_24h: false,
            show_seconds: true,
            show_date: false,
            show_weekday: true,
        };
        assert_eq!(ClockFormat::from_store(&st_wd), expected_wd);
        assert_eq!(ClockFormat::from_json(&v_wd), expected_wd);

        let _ = std::fs::remove_dir_all(&dir);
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
