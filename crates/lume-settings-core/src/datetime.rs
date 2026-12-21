//! Date & Time service (DateTimePage.qml): reads and writes timezone and NTP
//! via `timedatectl` (with `/etc/localtime` fallback for reading timezone) and
//! topbar clock display flags via `~/.config/lumeos/settings.json` (the live
//! store `lume-bar` watches), mirrored to `gsettings`
//! (`org.gnome.desktop.interface`) for GTK/GNOME apps.

use std::process::{Command, Stdio};

use serde_json::{Value, json};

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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PartialClockFormat {
    format_24h: Option<bool>,
    show_seconds: Option<bool>,
    show_date: Option<bool>,
    show_weekday: Option<bool>,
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

fn parse_gsettings_clock_partial(raw: &str) -> PartialClockFormat {
    let mut out = PartialClockFormat::default();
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
            "clock-format" => out.format_24h = Some(val.trim_matches('\'').trim() == "24h"),
            "clock-show-seconds" => out.show_seconds = Some(val == "true"),
            "clock-show-date" => out.show_date = Some(val == "true"),
            "clock-show-weekday" => out.show_weekday = Some(val == "true"),
            _ => {}
        }
    }
    out
}

/// Parses clock keys from `gsettings list-recursively org.gnome.desktop.interface`.
pub fn parse_gsettings_clock(raw: &str) -> ClockFormat {
    let p = parse_gsettings_clock_partial(raw);
    let d = ClockFormat::default();
    ClockFormat {
        format_24h: p.format_24h.unwrap_or(d.format_24h),
        show_seconds: p.show_seconds.unwrap_or(d.show_seconds),
        show_date: p.show_date.unwrap_or(d.show_date),
        show_weekday: p.show_weekday.unwrap_or(d.show_weekday),
    }
}

/// Resolves clock flags from `settings.json` first, falling back per-key to
/// `gsettings` output and finally [`ClockFormat::default`].
pub fn resolve_clock_format(settings: &store::Store, gsettings_raw: Option<&str>) -> ClockFormat {
    let gs = gsettings_raw.map(parse_gsettings_clock_partial).unwrap_or_default();
    let d = ClockFormat::default();
    let pick = |key: &str, gs_val: Option<bool>, default: bool| {
        settings.get(key).and_then(Value::as_bool).or(gs_val).unwrap_or(default)
    };
    ClockFormat {
        format_24h: pick(KEY_FORMAT_24H, gs.format_24h, d.format_24h),
        show_seconds: pick(KEY_SHOW_SECONDS, gs.show_seconds, d.show_seconds),
        show_date: pick(KEY_SHOW_DATE, gs.show_date, d.show_date),
        show_weekday: pick(KEY_SHOW_WEEKDAY, gs.show_weekday, d.show_weekday),
    }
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

/// Reads timezone, NTP and clock display flags once (`settings.json` first,
/// falling back per key to `gsettings`).
pub fn read() -> DateTimeState {
    let (mut timezone, ntp_enabled) = run_output("timedatectl", &["show", "-p", "Timezone", "-p", "NTP"])
        .map(|raw| parse_timedatectl(&raw))
        .unwrap_or_default();
    if timezone.is_empty()
        && let Some(tz) = read_timezone_from_etc()
    {
        timezone = tz;
    }
    let st = store::Store::open(store::default_path());
    let need_gsettings = [KEY_FORMAT_24H, KEY_SHOW_SECONDS, KEY_SHOW_DATE, KEY_SHOW_WEEKDAY]
        .iter()
        .any(|k| st.get(k).and_then(Value::as_bool).is_none());
    let gs_raw = if need_gsettings {
        run_output("gsettings", &["list-recursively", GSETTINGS_SCHEMA])
    } else {
        None
    };
    let clock = resolve_clock_format(&st, gs_raw.as_deref());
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

fn set_clock_setting(key: &str, on: bool) -> Result<(), String> {
    let mut st = store::Store::open(store::default_path());
    st.allow_create();
    st.set(key, json!(on)).map_err(|e| e.to_string())?;
    mirror_clock_gsetting(key, on);
    Ok(())
}

pub fn set_clock_format(format_24h: bool) -> Result<(), String> {
    set_clock_setting(KEY_FORMAT_24H, format_24h)
}

pub fn set_clock_show_seconds(on: bool) -> Result<(), String> {
    set_clock_setting(KEY_SHOW_SECONDS, on)
}

pub fn set_clock_show_date(on: bool) -> Result<(), String> {
    set_clock_setting(KEY_SHOW_DATE, on)
}

pub fn set_clock_show_weekday(on: bool) -> Result<(), String> {
    set_clock_setting(KEY_SHOW_WEEKDAY, on)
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
        assert_eq!(
            parse_gsettings_clock(raw_12h),
            ClockFormat {
                format_24h: false,
                show_seconds: DEFAULT_SHOW_SECONDS,
                show_date: DEFAULT_SHOW_DATE,
                show_weekday: DEFAULT_SHOW_WEEKDAY,
            }
        );
    }

    #[test]
    fn settings_json_takes_precedence_over_gsettings_per_key() {
        let dir = std::env::temp_dir().join(format!("lume-datetime-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"topbar_clock_date":false,"topbar_clock_seconds":true}"#).unwrap();

        let st = store::Store::open(&path);
        let gs = "\
org.gnome.desktop.interface clock-format '12h'
org.gnome.desktop.interface clock-show-date true
org.gnome.desktop.interface clock-show-seconds false
org.gnome.desktop.interface clock-show-weekday false
";
        assert_eq!(
            resolve_clock_format(&st, Some(gs)),
            ClockFormat {
                format_24h: false,
                show_seconds: true,
                show_date: false,
                show_weekday: false,
            }
        );
        // Without gsettings, missing keys fall back to sensible defaults.
        assert_eq!(
            resolve_clock_format(&st, None),
            ClockFormat {
                format_24h: true,
                show_seconds: true,
                show_date: false,
                show_weekday: true,
            }
        );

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
