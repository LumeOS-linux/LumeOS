//! Settings → Power: the battery (from /sys), the power profile
//! (powerprofilesctl), the lid action (logind), the lid state, and the idle
//! timeouts written to `~/.config/lumeos/idle.toml` for lume-idle.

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

// ---- idle: ~/.config/lumeos/idle.toml, read by lume-idle ----------------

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

/// The pids of this user's processes named `name` (by /proc/*/comm).
fn own_processes(name: &str) -> Vec<i32> {
    use std::os::unix::fs::MetadataExt;
    let uid = unsafe { libc::getuid() };
    let Ok(rd) = std::fs::read_dir("/proc") else { return Vec::new() };
    rd.flatten()
        .filter_map(|e| {
            let pid = e.file_name().to_string_lossy().parse::<i32>().ok()?;
            let ours = std::fs::metadata(e.path()).is_ok_and(|m| m.uid() == uid);
            let named = std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| c.trim() == name);
            (ours && named).then_some(pid)
        })
        .collect()
}

/// Whether this user's lume-idle runs (another user's does not count).
pub fn lume_idle_running() -> bool {
    !own_processes("lume-idle").is_empty()
}

/// The timeouts in `idle.toml` (created on first use, like lume-idle does).
pub fn read_idle(store: &Store) -> Idle {
    match crate::idle::load_or_create(crate::idle::store_idle(store)).0 {
        Ok(cfg) => cfg.idle,
        Err(e) => {
            log::warn!("{e}");
            crate::idle::DEFAULT_IDLE
        }
    }
}

/// Writes `idle` to `idle.toml` and tells lume-idle to reload (SIGHUP).
pub fn sync_idle(idle: Idle) -> std::io::Result<()> {
    crate::idle::write_timeouts(idle)?;
    reload_lume_idle();
    Ok(())
}

/// SIGHUP to this user's lume-idle: it rereads `idle.toml` and
/// `always_active` (it also watches both files; this is the explicit nudge).
pub fn reload_lume_idle() {
    for pid in own_processes("lume-idle") {
        unsafe { libc::kill(pid, libc::SIGHUP) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_processes_are_only_this_users() {
        // This test process: ours, by its comm name.
        let comm = std::fs::read_to_string("/proc/self/comm").unwrap();
        let me = std::process::id() as i32;
        assert!(own_processes(comm.trim()).contains(&me));
        // pid 1 runs as root: never listed for an unprivileged user.
        if unsafe { libc::getuid() } != 0 {
            let init = std::fs::read_to_string("/proc/1/comm").unwrap_or_default();
            assert!(!own_processes(init.trim()).contains(&1));
        }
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
