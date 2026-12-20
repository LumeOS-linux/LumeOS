//! Settings → Power: the battery (from /sys), the power profile
//! (powerprofilesctl), the lid action (logind), the lid state, and the idle
//! timeouts written to `~/.config/lumeos/idle.toml` for lume-idle (and still
//! mirrored to hypridle.conf while a Hyprland session runs hypridle).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::store::Store;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Battery {
    pub level: u32,
    /// "charging", "discharging", "fully-charged", "pending-charge"...
    pub state: String,
    /// "1.5 hours until full", "3.2 hours left", or "".
    pub time: String,
    /// Wh, when the battery reports them.
    pub full: f64,
    pub design: f64,
}

impl Battery {
    pub fn health(&self) -> f64 {
        if self.design > 0.0 { self.full / self.design } else { 0.0 }
    }
}

fn read_num(dir: &Path, name: &str) -> Option<f64> {
    std::fs::read_to_string(dir.join(name)).ok()?.trim().parse().ok()
}

fn read_str(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// The system battery: type Battery and not scope Device (a mouse's battery
/// is type Battery too).
pub fn battery_dir() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir("/sys/class/power_supply").ok()?.flatten().map(|e| e.path()).collect();
    dirs.sort();
    dirs.into_iter().find(|d| read_str(d, "type") == "Battery" && read_str(d, "scope") != "Device")
}

/// upower's way of saying a duration: "42 minutes", "1.5 hours".
pub fn humanize_hours(h: f64) -> String {
    if h < 1.0 { format!("{} minutes", (h * 60.0).round() as u64) } else { format!("{:.1} hours", h) }
}

/// Reads the battery from /sys (no process): level, state, time to
/// full/empty (energy and power, or charge and current), capacity.
pub fn read_battery_at(dir: &Path) -> Battery {
    let status = read_str(dir, "status").to_lowercase();
    // energy_* (µWh) and power_now (µW), or charge_* (µAh) and current_now (µA).
    let (now, full, design, rate) = match read_num(dir, "energy_now") {
        Some(n) => (n, read_num(dir, "energy_full"), read_num(dir, "energy_full_design"), read_num(dir, "power_now")),
        None => (
            read_num(dir, "charge_now").unwrap_or(0.0),
            read_num(dir, "charge_full"),
            read_num(dir, "charge_full_design"),
            read_num(dir, "current_now"),
        ),
    };
    let level = read_num(dir, "capacity").map(|c| c.round() as u32).unwrap_or_else(|| match full {
        Some(f) if f > 0.0 => (now / f * 100.0).round() as u32,
        _ => 0,
    });
    let state = match status.as_str() {
        "charging" => "charging",
        "discharging" => "discharging",
        "full" => "fully-charged",
        // Held by the charge threshold: upower calls it full from 90 % on.
        "not charging" if level >= 90 => "fully-charged",
        "not charging" => "pending-charge",
        _ => "unknown",
    }
    .to_string();
    let rate = rate.unwrap_or(0.0).abs();
    let time = match (state.as_str(), full) {
        ("charging", Some(f)) if rate > 0.0 && f > now => format!("{} until full", humanize_hours((f - now) / rate)),
        ("discharging", _) if rate > 0.0 && now > 0.0 => format!("{} left", humanize_hours(now / rate)),
        _ => String::new(),
    };
    // µWh → Wh (µAh stays proportional; only the ratio and the rounding are shown).
    Battery { level, state, time, full: full.unwrap_or(0.0) / 1e6, design: design.unwrap_or(0.0) / 1e6 }
}

pub fn read_battery() -> Option<Battery> {
    battery_dir().map(|d| read_battery_at(&d))
}

/// Whether a process named `name` runs (by /proc/*/comm, no pgrep).
pub fn process_running(name: &str) -> bool {
    let Ok(rd) = std::fs::read_dir("/proc") else { return false };
    rd.flatten()
        .filter(|e| e.file_name().to_string_lossy().chars().all(|c| c.is_ascii_digit()))
        .any(|e| std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| c.trim() == name))
}

/// The lid is closed (ACPI), false when there is no lid.
pub fn lid_closed() -> bool {
    let Ok(rd) = std::fs::read_dir("/proc/acpi/button/lid") else { return false };
    rd.flatten().any(|e| std::fs::read_to_string(e.path().join("state")).is_ok_and(|s| s.contains("closed")))
}

fn output(cmd: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(cmd).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

pub const PROFILES: [&str; 3] = ["power-saver", "balanced", "performance"];

pub fn profile() -> String {
    output("powerprofilesctl", &["get"]).filter(|s| !s.is_empty()).unwrap_or_else(|| "balanced".into())
}

pub fn set_profile(p: &str) {
    let _ = Command::new("powerprofilesctl").args(["set", p]).stdin(Stdio::null()).status();
}

pub const LID_ACTIONS: [&str; 4] = ["suspend", "lock", "hibernate", "ignore"];
pub const LID_LABELS: [&str; 4] = ["Suspend", "Lock screen", "Hibernate", "Do nothing"];

/// logind's HandleLidSwitch as it runs (a drop-in may override
/// logind.conf, so the file is not read).
pub fn lid_action() -> String {
    let raw = output(
        "busctl",
        &["get-property", "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager", "HandleLidSwitch"],
    )
    .unwrap_or_default();
    // `s "suspend"`
    let v = raw.split('"').nth(1).unwrap_or("").to_string();
    if LID_ACTIONS.contains(&v.as_str()) { v } else { "suspend".into() }
}

/// Writes HandleLidSwitch in /etc/systemd/logind.conf (asks for
/// authentication; applies on the next login).
pub fn set_lid_action(action: &str) {
    if !LID_ACTIONS.contains(&action) {
        return;
    }
    let _ = Command::new("pkexec")
        .args(["sh", "-c", &format!("sed -i 's/^#*HandleLidSwitch=.*/HandleLidSwitch={action}/' /etc/systemd/logind.conf")])
        .stdin(Stdio::null())
        .status();
}

// ---- idle: settings.json → hypridle.conf ---------------------------------

pub const IDLE_OPEN: &str = "# >>> lume:idle >>>";
pub const IDLE_CLOSE: &str = "# <<< lume:idle <<<";
const LEGACY_IDLE_OPEN: &str = "# >>> gr08:idle >>>";
const LEGACY_IDLE_CLOSE: &str = "# <<< gr08:idle <<<";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Idle {
    /// Minutes; 0 = never.
    pub lock: i64,
    pub dpms: i64,
    pub suspend_battery: i64,
    pub suspend_ac: i64,
}

impl Idle {
    /// From settings.json, with the shell's defaults and the old single
    /// `idle_suspend` key as fallback for both suspends.
    pub fn from_store(s: &Store) -> Idle {
        let legacy = s.get("idle_suspend").and_then(|v| v.as_i64());
        Idle {
            lock: s.i64("idle_lock", 5),
            dpms: s.i64("idle_dpms", 6),
            suspend_battery: s.get("idle_suspend_battery").and_then(|v| v.as_i64()).or(legacy).unwrap_or(15),
            suspend_ac: s.get("idle_suspend_ac").and_then(|v| v.as_i64()).or(legacy).unwrap_or(0),
        }
    }
}

fn listener(minutes: i64, on_timeout: &str, on_resume: Option<&str>) -> String {
    let mut s = format!("listener {{\n    timeout = {}\n    on-timeout = {on_timeout}\n", minutes * 60);
    if let Some(r) = on_resume {
        s += &format!("    on-resume = {r}\n");
    }
    s + "}\n"
}

/// The managed block for `idle`. With a battery and two different suspend
/// timeouts, one listener per source, each behind idle-suspend.sh (which
/// lets through only the one of the current source).
pub fn idle_block(idle: Idle, has_battery: bool, idle_suspend_script: &str) -> String {
    let mut l = String::new();
    if idle.lock > 0 {
        l += &listener(idle.lock, "loginctl lock-session   # runs the general block's lock_cmd", None);
    }
    if idle.dpms > 0 {
        l += &listener(idle.dpms, "lume-dpms off", Some("lume-dpms on"));
    }
    if !has_battery {
        if idle.suspend_ac > 0 {
            l += &listener(idle.suspend_ac, "systemctl suspend", None);
        }
    } else if idle.suspend_battery == idle.suspend_ac {
        if idle.suspend_battery > 0 {
            l += &listener(idle.suspend_battery, "systemctl suspend", None);
        }
    } else {
        if idle.suspend_battery > 0 {
            l += &listener(idle.suspend_battery, &format!("{idle_suspend_script} battery"), None);
        }
        if idle.suspend_ac > 0 {
            l += &listener(idle.suspend_ac, &format!("{idle_suspend_script} ac"), None);
        }
    }
    format!("{IDLE_OPEN}\n{l}{IDLE_CLOSE}")
}

const CONF_HEADER: &str = "# hypridle config — managed by lumeos.
# The idle timeouts live in ~/.config/lumeos/settings.json and are
# mirrored here by lume-settings.
# Everything between the markers \"# >>> lume:idle >>>\" and \"# <<< lume:idle <<<\"
# is regenerated; the rest is preserved (edit freely).

general {
    lock_cmd = hyprlock          # lock command
    before_sleep_cmd = hyprlock  # locks before suspending
    after_sleep_cmd = lume-dpms on
}

";

/// Upgrades the legacy default `after_sleep_cmd = hyprctl dispatch dpms on`
/// line outside the managed block to `lume-dpms on` so existing configs work
/// in both LumeOS (`lume-comp`) and Hyprland, while leaving custom commands
/// and comments untouched.
fn migrate_after_sleep_line(line: &str) -> std::borrow::Cow<'_, str> {
    let (code, comment) = match line.find('#') {
        Some(idx) => (&line[..idx], &line[idx..]),
        None => (line, ""),
    };
    let trimmed = code.trim();
    let Some((key, val)) = trimmed.split_once('=') else {
        return std::borrow::Cow::Borrowed(line);
    };
    if key.trim() == "after_sleep_cmd" && val.trim() == "hyprctl dispatch dpms on" {
        let indent_len = line.len() - line.trim_start().len();
        let indent = &line[..indent_len];
        let trailing_ws_len = code.len() - code.trim_end().len();
        let sep = &code[code.len() - trailing_ws_len..];
        return std::borrow::Cow::Owned(format!(
            "{indent}after_sleep_cmd = lume-dpms on{sep}{comment}"
        ));
    }
    std::borrow::Cow::Borrowed(line)
}

/// `conf` with its managed block replaced by `block` (recognizing both current
/// `lume:idle` and legacy `gr08:idle` markers so upgrades replace in place;
/// appended when there are no markers; a new file gets the header). Lines
/// outside are kept (except upgrading the legacy default
/// `after_sleep_cmd = hyprctl dispatch dpms on`). Returns `InvalidData` if an
/// opening marker has no matching closing marker, refusing to truncate the
/// rest of `hypridle.conf`.
pub fn replace_block(conf: Option<&str>, block: &str) -> std::io::Result<String> {
    let Some(conf) = conf else { return Ok(format!("{CONF_HEADER}{block}\n")) };
    let lines: Vec<&str> = conf.lines().collect();
    let marker = lines.iter().enumerate().find_map(|(idx, &l)| {
        if l == IDLE_OPEN {
            Some((idx, IDLE_OPEN, IDLE_CLOSE))
        } else if l == LEGACY_IDLE_OPEN {
            Some((idx, LEGACY_IDLE_OPEN, LEGACY_IDLE_CLOSE))
        } else {
            None
        }
    });
    let Some((open_idx, open_marker, close_marker)) = marker else {
        let mut out = String::with_capacity(conf.len() + block.len() + 4);
        for line in &lines {
            out += &migrate_after_sleep_line(line);
            out.push('\n');
        }
        out.push('\n');
        out += block;
        out.push('\n');
        return Ok(out);
    };
    let Some(close_rel) = lines[open_idx + 1..].iter().position(|&l| l == close_marker) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("unclosed {open_marker} marker without matching {close_marker}"),
        ));
    };
    let close_idx = open_idx + 1 + close_rel;
    let mut out = String::with_capacity(conf.len() + block.len());
    for line in &lines[..open_idx] {
        out += &migrate_after_sleep_line(line);
        out.push('\n');
    }
    out += block;
    out.push('\n');
    for line in &lines[close_idx + 1..] {
        out += &migrate_after_sleep_line(line);
        out.push('\n');
    }
    Ok(out)
}

pub fn hypridle_conf_path() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}/.config", std::env::var("HOME").unwrap_or_default()));
    PathBuf::from(base).join("hypr/hypridle.conf")
}

/// The idle daemons Settings knows; any one of them applies the timeouts.
pub const IDLE_DAEMONS: [&str; 3] = ["lume-idle", "hypridle", "swayidle"];

/// Whether an idle daemon runs.
pub fn idle_daemon_running() -> bool {
    IDLE_DAEMONS.iter().any(|d| process_running(d))
}

/// Writes `idle` to `~/.config/lumeos/idle.toml`, which lume-idle reloads
/// on its own. A Hyprland session's hypridle still gets hypridle.conf.
pub fn sync_idle(idle: Idle) -> std::io::Result<()> {
    crate::idle::write_timeouts(idle)?;
    if process_running("hypridle") {
        sync_hypridle(idle)?;
    }
    Ok(())
}

/// Mirrors `idle` to hypridle.conf and restarts hypridle when it runs (or
/// its user service when enabled).
pub fn sync_hypridle(idle: Idle) -> std::io::Result<()> {
    let script = crate::shell_ipc::script_path("idle-suspend.sh");
    let block = idle_block(idle, battery_dir().is_some(), &script.to_string_lossy());
    let path = hypridle_conf_path();
    let current = std::fs::read_to_string(&path).ok();
    let next = replace_block(current.as_deref(), &block)?;
    if current.as_deref() != Some(next.as_str()) {
        crate::store::write_atomic(&path, next.as_bytes())?;
    }
    if process_running("hypridle") {
        let _ = Command::new("pkill").args(["-x", "hypridle"]).status();
        std::thread::sleep(std::time::Duration::from_millis(300));
        if !lume_wm::lume_comp::try_exec_command("hypridle", std::iter::empty::<&str>()).handled() {
            let _ = Command::new("setsid").args(["-f", "hypridle"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    } else if Command::new("systemctl")
        .args(["--user", "is-enabled", "hypridle.service"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
    {
        let _ = Command::new("systemctl").args(["--user", "restart", "hypridle.service"]).status();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_per_source() {
        let i = Idle { lock: 5, dpms: 6, suspend_battery: 15, suspend_ac: 0 };
        let b = idle_block(i, true, "/s/idle-suspend.sh");
        assert!(b.contains("timeout = 300\n"));
        assert!(b.contains("timeout = 360\n"));
        assert!(b.contains("on-timeout = lume-dpms off"));
        assert!(b.contains("on-resume = lume-dpms on"));
        assert!(!b.contains("hyprctl"));
        assert!(b.contains("on-timeout = /s/idle-suspend.sh battery"));
        assert!(!b.contains(" ac\n"));
        let same = idle_block(Idle { suspend_ac: 15, ..i }, true, "/s");
        assert_eq!(same.matches("systemctl suspend").count(), 1);
        let desk = idle_block(Idle { suspend_ac: 0, ..i }, false, "/s");
        assert!(!desk.contains("suspend"));
    }

    #[test]
    fn after_sleep_uses_lume_dpms_and_migrates_legacy_default_only() {
        let block = idle_block(
            Idle { lock: 5, dpms: 6, suspend_battery: 15, suspend_ac: 0 },
            true,
            "/s/idle-suspend.sh",
        );
        let fresh = replace_block(None, &block).unwrap();
        assert!(fresh.contains("after_sleep_cmd = lume-dpms on"));
        assert!(!fresh.contains("hyprctl"));

        let legacy = "general {\n    lock_cmd = mylock\n    after_sleep_cmd = hyprctl dispatch dpms on  # wake\n}\n# >>> lume:idle >>>\nold\n# <<< lume:idle <<<\n";
        let upgraded = replace_block(Some(legacy), &block).unwrap();
        assert!(upgraded.contains("    lock_cmd = mylock\n"));
        assert!(upgraded.contains("    after_sleep_cmd = lume-dpms on  # wake\n"));
        assert!(!upgraded.contains("hyprctl"));

        let custom = "general {\n    # after_sleep_cmd = hyprctl dispatch dpms on\n    after_sleep_cmd = custom-wake\n}\n# >>> lume:idle >>>\nold\n# <<< lume:idle <<<\n";
        let kept = replace_block(Some(custom), &block).unwrap();
        assert!(kept.contains("    # after_sleep_cmd = hyprctl dispatch dpms on\n"));
        assert!(kept.contains("    after_sleep_cmd = custom-wake\n"));
    }

    #[test]
    fn replaces_only_the_block() {
        let conf = "general {\n}\n# >>> lume:idle >>>\nold\n# <<< lume:idle <<<\n# mine\n";
        let out = replace_block(Some(conf), "# >>> lume:idle >>>\nnew\n# <<< lume:idle <<<").unwrap();
        assert_eq!(out, "general {\n}\n# >>> lume:idle >>>\nnew\n# <<< lume:idle <<<\n# mine\n");
        let appended = replace_block(Some("x"), "B").unwrap();
        assert_eq!(appended, "x\n\nB\n");
        assert!(replace_block(None, "B").unwrap().starts_with("# hypridle config"));
    }

    #[test]
    fn replaces_legacy_gr08_idle_block_in_place() {
        let legacy_conf = "\
# hypridle config — managed by gr08-shell.
# Idle timeouts live in ~/.config/marzeq-shell/settings.json and are
# mirrored here by scripts/hypridle-sync.sh.
# Everything between the markers \"# >>> gr08:idle >>>\" and \"# <<< gr08:idle <<<\"
# is regenerated; the rest is preserved (edit freely).

general {
    # lock.sh renders hyprlock widgets per monitor scale and locks;
    # pidof avoids opening a second hyprlock if already locked.
    lock_cmd = pidof hyprlock || ~/.config/hypr/scripts/lock.sh
    before_sleep_cmd = loginctl lock-session  # lock before suspend
    after_sleep_cmd = hyprctl dispatch dpms on
}

# >>> gr08:idle >>>
listener {
    timeout = 300
    on-timeout = loginctl lock-session   # runs the general block's lock_cmd
}
listener {
    timeout = 360
    on-timeout = hyprctl dispatch dpms off
    on-resume = hyprctl dispatch dpms on
}
listener {
    timeout = 1500
    on-timeout = systemctl suspend
}
# <<< gr08:idle <<<
";
        let block = idle_block(
            Idle { lock: 5, dpms: 6, suspend_battery: 25, suspend_ac: 25 },
            true,
            "/s/idle-suspend.sh",
        );
        let out = replace_block(Some(legacy_conf), &block).unwrap();

        assert_eq!(out.lines().filter(|&l| l == IDLE_OPEN).count(), 1);
        assert_eq!(out.lines().filter(|&l| l == IDLE_CLOSE).count(), 1);
        assert_eq!(out.lines().filter(|&l| l == LEGACY_IDLE_OPEN).count(), 0);
        assert_eq!(out.lines().filter(|&l| l == LEGACY_IDLE_CLOSE).count(), 0);
        assert_eq!(out.matches("listener {").count(), 3);
        assert_eq!(out.matches("loginctl lock-session").count(), 2);
        assert_eq!(out.matches("systemctl suspend").count(), 1);
        assert!(out.contains("timeout = 300\n"));
        assert!(out.contains("timeout = 360\n"));
        assert!(out.contains("timeout = 1500\n"));
        assert!(out.contains("    lock_cmd = pidof hyprlock || ~/.config/hypr/scripts/lock.sh\n"));
        assert!(out.contains("    before_sleep_cmd = loginctl lock-session  # lock before suspend\n"));
        assert!(out.contains("    after_sleep_cmd = lume-dpms on\n"));
        assert!(out.contains("    on-timeout = lume-dpms off\n"));
        assert!(out.contains("    on-resume = lume-dpms on\n"));
        assert!(!out.contains("hyprctl"));
        assert!(out.contains("\"# >>> gr08:idle >>>\""));

        // Running a second time is idempotent and keeps a single managed block.
        assert_eq!(replace_block(Some(&out), &block).unwrap(), out);

        // Unclosed legacy block fails safely instead of truncating trailing lines.
        let unclosed = "general {\n}\n# >>> gr08:idle >>>\nold\n# user custom listener\n";
        let err = replace_block(Some(unclosed), &block).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn unclosed_marker_returns_error_instead_of_truncating() {
        let unclosed = "general {\n}\n# >>> lume:idle >>>\nold\n# user custom listener\nlistener {\n}\n";
        let err = replace_block(Some(unclosed), "# >>> lume:idle >>>\nnew\n# <<< lume:idle <<<").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

        // A stray closing marker before the opening marker also fails instead of truncating.
        let reversed = "# <<< lume:idle <<<\n# >>> lume:idle >>>\n# important user content\n";
        let err2 = replace_block(Some(reversed), "# >>> lume:idle >>>\nnew\n# <<< lume:idle <<<").unwrap_err();
        assert_eq!(err2.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn battery_from_sysfs() {
        let d = std::env::temp_dir().join(format!("lume-bat-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for (k, v) in [
            ("status", "Discharging"),
            ("capacity", "80"),
            ("energy_now", "40000000"),
            ("energy_full", "50000000"),
            ("energy_full_design", "55000000"),
            ("power_now", "10000000"),
        ] {
            std::fs::write(d.join(k), v).unwrap();
        }
        let b = read_battery_at(&d);
        assert_eq!(b.level, 80);
        assert_eq!(b.state, "discharging");
        assert_eq!(b.time, "4.0 hours left");
        assert!((b.health() - 50.0 / 55.0).abs() < 1e-9);
        // Held by the charge threshold: full from 90 %, as upower says it.
        std::fs::write(d.join("status"), "Not charging").unwrap();
        assert_eq!(read_battery_at(&d).state, "pending-charge");
        std::fs::write(d.join("capacity"), "91").unwrap();
        assert_eq!(read_battery_at(&d).state, "fully-charged");
    }
}
