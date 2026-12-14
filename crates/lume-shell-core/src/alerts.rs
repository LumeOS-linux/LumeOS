// SPDX-License-Identifier: GPL-3.0-or-later
//! System alerts: low battery and full disks, sent as ordinary notifications
//! (`org.freedesktop.Notifications` with `app_name = "System"`), so they toast,
//! land in history and group under one "System" pill.
//!
//! Port of the QML shell's `services/SystemAlerts.qml`, with zero forked
//! processes: sysfs is read directly for the laptop's own battery (every 60 s),
//! `/proc/self/mounts` + `libc::statvfs` for real filesystems (every 5 min),
//! and `zbus` sends the D-Bus `Notify` call.
//!
//! What was already alerted is persisted in `$XDG_CACHE_HOME/lumeos/system-alerts.json`
//! (same path and JSON shape as the QML shell) so reloads and restarts do not
//! re-announce a disk or battery already at that level.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

// Battery thresholds (%).
const BAT_WARN: u8 = 20;
const BAT_CRITICAL: u8 = 10;
const BAT_EMERGENCY: u8 = 5;
const BAT_REARM: u8 = 25;
/// Sentinel meaning no low-battery threshold has fired during this discharge.
pub const BAT_UNALERTED: u8 = 101;

// Disk thresholds.
const DISK_WARN: u8 = 90;
const DISK_CRITICAL: u8 = 95;
const DISK_REARM: u8 = 85;
const DISK_MIN_FREE_GIB: f64 = 5.0;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

const BAT_INTERVAL: Duration = Duration::from_secs(60);
const DISK_INTERVAL: Duration = Duration::from_secs(300);

const NOTIF_DEST: &str = "org.freedesktop.Notifications";
const NOTIF_PATH: &str = "/org/freedesktop/Notifications";
const NOTIF_IFACE: &str = "org.freedesktop.Notifications";

/// A notification to send on `org.freedesktop.Notifications`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub summary: String,
    pub body: String,
    pub critical: bool,
    pub icon: &'static str,
}

impl Alert {
    /// Freedesktop `urgency` hint byte: 2 = critical, 1 = normal.
    pub fn urgency(&self) -> u8 {
        if self.critical { 2 } else { 1 }
    }

    /// Expire timeout in milliseconds (matches `SystemAlerts.qml`).
    pub fn timeout_ms(&self) -> i32 {
        if self.critical { 30_000 } else { 10_000 }
    }
}

/// Pure low-battery alert state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Battery {
    /// Lowest threshold already alerted this discharge (`101` = none).
    pub alerted: u8,
    last_status: String,
}

impl Default for Battery {
    fn default() -> Self {
        Self::new(BAT_UNALERTED)
    }
}

impl Battery {
    pub fn new(alerted: u8) -> Self {
        Self { alerted, last_status: String::new() }
    }

    /// Evaluates one `(capacity, status)` reading from sysfs.
    ///
    /// Fires at 20% (normal), 10% and 5% (critical) while `status == "Discharging"`,
    /// once per threshold per discharge. Re-arms when not discharging or above 25%.
    /// If unplugged while already low, alerts once immediately at the current level.
    pub fn on_reading(&mut self, capacity: u8, status: &str) -> Option<Alert> {
        if status.is_empty() {
            return None;
        }
        let discharging = status == "Discharging";
        // Re-arm: on the charger, or comfortably above the first level.
        if !discharging || capacity > BAT_REARM {
            self.alerted = BAT_UNALERTED;
        }
        // The charger just went away with the battery already low: say so
        // once, at the current level, instead of waiting for the next one.
        let unplugged = discharging && !self.last_status.is_empty() && self.last_status != "Discharging";
        self.last_status.clear();
        self.last_status.push_str(status);
        if !discharging {
            return None;
        }

        let level = if capacity <= BAT_EMERGENCY {
            BAT_EMERGENCY
        } else if capacity <= BAT_CRITICAL {
            BAT_CRITICAL
        } else if capacity <= BAT_WARN {
            BAT_WARN
        } else {
            0
        };
        if level == 0 || (level >= self.alerted && !unplugged) {
            return None;
        }
        self.alerted = level;

        let critical = level <= BAT_CRITICAL;
        let body = if level == BAT_EMERGENCY {
            "Plug in now — the laptop will shut down soon."
        } else if critical {
            "Plug in the charger soon."
        } else {
            "Consider plugging in the charger."
        };
        Some(Alert {
            summary: format!("Battery at {capacity}%"),
            body: body.to_string(),
            critical,
            icon: if critical { "battery-caution" } else { "battery-low" },
        })
    }
}

/// One mounted filesystem reading for [`Disks::on_reading`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// Mount source (column 0 of `/proc/self/mounts`, e.g. `/dev/nvme0n1p2`).
    /// Also the key stored in the persisted state JSON.
    pub device: String,
    /// Filesystem device id (`st_dev` from `metadata(mount_point).dev()`).
    /// Non-zero values are deduplicated alongside `device` so bind mounts and
    /// alternate device paths share one alert.
    pub dev_id: u64,
    /// Mount point path (e.g. `/`, `/boot`).
    pub mount_point: String,
    /// Total filesystem size in bytes.
    pub size_bytes: u64,
    /// Available space for non-root users in bytes.
    pub avail_bytes: u64,
    /// Used percentage (0..=100), matching `df`'s ceiling calculation.
    pub used_pct: u8,
}

/// Pure disk-full alert state machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Disks {
    /// Backing device -> highest level alerted (`1` = warn, `2` = critical).
    pub alerted: BTreeMap<String, u8>,
}

impl Disks {
    pub fn new(alerted: BTreeMap<String, u8>) -> Self {
        Self { alerted }
    }

    /// Evaluates a snapshot of mounted filesystems.
    ///
    /// Alerts at 90% (normal) and at 95% or under 5 GiB free (critical), with
    /// the free-space floor scaled down to 5% of filesystem size for small
    /// partitions (like `/boot`). Re-arms below 85% and above the floor.
    /// Only the first mount per device is evaluated (so btrfs subvolumes on one
    /// pool alert once).
    pub fn on_reading(&mut self, mounts: &[Mount]) -> Vec<Alert> {
        let mut seen_devices: HashSet<&str> = HashSet::new();
        let mut seen_dev_ids: HashSet<u64> = HashSet::new();
        let mut alerts = Vec::new();

        for m in mounts {
            if m.size_bytes == 0 {
                continue;
            }
            if !seen_devices.insert(m.device.as_str()) {
                continue;
            }
            if m.dev_id != 0 && !seen_dev_ids.insert(m.dev_id) {
                continue;
            }

            let size_gib = m.size_bytes as f64 / GIB;
            let free_gib = m.avail_bytes as f64 / GIB;
            // 5 GiB free is "almost full" on a big disk, not on a 4 GiB /boot
            // (which can never HAVE 5 GiB free): the floor is at most 5% of it.
            let floor_gib = DISK_MIN_FREE_GIB.min(size_gib * 0.05);
            let pct = m.used_pct;

            let level: u8 = if pct >= DISK_CRITICAL || free_gib < floor_gib {
                2
            } else if pct >= DISK_WARN {
                1
            } else {
                0
            };
            if pct < DISK_REARM && free_gib >= floor_gib {
                self.alerted.remove(&m.device);
                continue;
            }
            let prev = self.alerted.get(&m.device).copied().unwrap_or(0);
            if level == 0 || level <= prev {
                continue;
            }
            self.alerted.insert(m.device.clone(), level);

            let critical = level == 2;
            let free = if free_gib >= 10.0 {
                format!("{} GB", free_gib.round() as u64)
            } else {
                format!("{free_gib:.1} GB")
            };
            alerts.push(Alert {
                summary: format!(
                    "Disk {}: {}",
                    if critical { "almost full" } else { "filling up" },
                    m.mount_point,
                ),
                body: format!("{pct}% used, {free} free."),
                critical,
                icon: "drive-harddisk",
            });
        }

        alerts
    }
}

/// On-disk JSON shape shared with QML `SystemAlerts.qml`:
/// `{"disk":{"/dev/nvme0n1p2":1},"bat":101}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedState {
    #[serde(default)]
    pub disk: BTreeMap<String, u8>,
    #[serde(default = "default_bat_alerted")]
    pub bat: u8,
}

fn default_bat_alerted() -> u8 {
    BAT_UNALERTED
}

impl Default for PersistedState {
    fn default() -> Self {
        Self { disk: BTreeMap::new(), bat: BAT_UNALERTED }
    }
}

/// Cache file path: `$XDG_CACHE_HOME/lumeos/system-alerts.json` (fallback `~/.cache`).
pub fn state_path() -> PathBuf {
    let base = std::env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}/.cache", std::env::var("HOME").unwrap_or_default()));
    PathBuf::from(base).join("lumeos").join("system-alerts.json")
}

fn load_state(path: &Path) -> PersistedState {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return PersistedState::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_state(path: &Path, state: &PersistedState) {
    let Ok(mut json) = serde_json::to_string(state) else { return };
    json.push('\n');
    if let Some(parent) = path.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        log::warn!("alerts: failed to create {}: {err}", parent.display());
        return;
    }
    // Atomic replace so a crash mid-write never leaves truncated JSON.
    let tmp = path.with_extension("json.tmp");
    if let Err(err) = std::fs::write(&tmp, &json) {
        log::warn!("alerts: failed to write {}: {err}", tmp.display());
        return;
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        log::warn!("alerts: failed to rename {} -> {}: {err}", tmp.display(), path.display());
        let _ = std::fs::remove_file(&tmp);
    }
}

// ===== sysfs battery I/O =====

fn find_battery_dir_in(root: &Path) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for dir in entries {
        let kind = std::fs::read_to_string(dir.join("type")).ok();
        if kind.as_deref().map(str::trim) != Some("Battery") {
            continue;
        }
        let scope = std::fs::read_to_string(dir.join("scope")).ok();
        if scope.as_deref().map(str::trim) == Some("Device") {
            continue;
        }
        return Some(dir);
    }
    None
}

fn read_battery(dir: &Path) -> Option<(u8, String)> {
    let cap: u8 = std::fs::read_to_string(dir.join("capacity")).ok()?.trim().parse().ok()?;
    let status = std::fs::read_to_string(dir.join("status")).ok()?.trim().to_string();
    if status.is_empty() {
        return None;
    }
    Some((cap, status))
}

// ===== /proc/self/mounts + statvfs I/O =====

/// Mirrors the QML `df -x ...` exclusions plus kernel pseudo-filesystems that
/// `df` skips without `-a` (avoiding `statvfs` on virtual/automount paths).
fn is_excluded_fstype(fstype: &str) -> bool {
    matches!(
        fstype,
        // QML explicit -x exclusions:
        "tmpfs"
            | "devtmpfs"
            | "efivarfs"
            | "overlay"
            | "squashfs"
            | "fuse.portal"
            | "fuse.gvfsd-fuse"
            // Pseudo / kernel virtual filesystems skipped by `df` without `-a`:
            | "proc"
            | "sysfs"
            | "devpts"
            | "securityfs"
            | "cgroup"
            | "cgroup2"
            | "pstore"
            | "bpf"
            | "autofs"
            | "tracefs"
            | "mqueue"
            | "configfs"
            | "hugetlbfs"
            | "fusectl"
            | "debugfs"
            | "binfmt_misc"
            | "nsfs"
            | "selinuxfs"
            | "ramfs"
            | "rootfs"
            | "rpc_pipefs"
            | "nfsd"
            | "pipefs"
            | "sockfs"
            | "anon_inodefs"
            | "binder"
    )
}

/// Decodes `/proc/self/mounts` octal escapes (`\040`, `\011`, `\012`, `\134`).
fn unescape_mount_field(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_string();
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(|b| (b'0'..=b'7').contains(b))
        {
            let val = ((bytes[i + 1] - b'0') << 6)
                | ((bytes[i + 2] - b'0') << 3)
                | (bytes[i + 3] - b'0');
            out.push(val);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses `/proc/self/mounts` content into `(source, mount_point)` pairs for
/// non-excluded filesystems.
fn parse_mounts(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let (Some(source), Some(target), Some(fstype)) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        if is_excluded_fstype(fstype) {
            continue;
        }
        out.push((unescape_mount_field(source), unescape_mount_field(target)));
    }
    out
}

/// Computes `df`'s `Use%` (ceiling of `used / (used + avail)`).
fn used_percent(blocks: u64, bfree: u64, bavail: u64) -> u8 {
    let used = blocks.saturating_sub(bfree);
    let nonroot_total = used.saturating_add(bavail);
    if nonroot_total == 0 {
        return 0;
    }
    (used as u128).saturating_mul(100).div_ceil(nonroot_total as u128).min(100) as u8
}

fn stat_mount(mount_point: &str) -> Option<(u64, u64, u64, u8)> {
    let dev_id = std::fs::metadata(mount_point).ok()?.dev();
    let c_path = CString::new(Path::new(mount_point).as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` is a valid NUL-terminated path and `stat` is a valid
    // writable `libc::statvfs` struct.
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    if stat.f_blocks == 0 {
        return None;
    }
    let frsize = if stat.f_frsize > 0 { stat.f_frsize as u64 } else { stat.f_bsize as u64 };
    let blocks = stat.f_blocks as u64;
    let bfree = stat.f_bfree as u64;
    let bavail = stat.f_bavail as u64;
    let size_bytes = blocks.saturating_mul(frsize);
    let avail_bytes = bavail.saturating_mul(frsize);
    let pct = used_percent(blocks, bfree, bavail);
    Some((dev_id, size_bytes, avail_bytes, pct))
}

fn read_mounts() -> Vec<Mount> {
    let Ok(text) = std::fs::read_to_string("/proc/self/mounts") else {
        return Vec::new();
    };
    let mut seen_sources: HashSet<String> = HashSet::new();
    let mut seen_dev_ids: HashSet<u64> = HashSet::new();
    let mut mounts = Vec::new();

    for (source, mount_point) in parse_mounts(&text) {
        if seen_sources.contains(&source) {
            continue;
        }
        let Some((dev_id, size_bytes, avail_bytes, used_pct)) = stat_mount(&mount_point) else {
            continue;
        };
        if dev_id != 0 && !seen_dev_ids.insert(dev_id) {
            continue;
        }
        seen_sources.insert(source.clone());
        mounts.push(Mount { device: source, dev_id, mount_point, size_bytes, avail_bytes, used_pct });
    }
    mounts
}

// ===== D-Bus delivery =====

async fn deliver(conn: &mut Option<zbus::Connection>, alert: &Alert) {
    if conn.is_none() {
        match zbus::Connection::session().await {
            Ok(c) => *conn = Some(c),
            Err(err) => {
                log::warn!("alerts: session bus unavailable: {err}");
                return;
            }
        }
    }
    let Some(c) = conn.as_ref() else { return };
    let mut hints: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
    hints.insert("urgency", zbus::zvariant::Value::from(alert.urgency()));
    let actions: &[&str] = &[];
    let res = c
        .call_method(
            Some(NOTIF_DEST),
            NOTIF_PATH,
            Some(NOTIF_IFACE),
            "Notify",
            &(
                "System",
                0u32,
                alert.icon,
                alert.summary.as_str(),
                alert.body.as_str(),
                actions,
                hints,
                alert.timeout_ms(),
            ),
        )
        .await;
    if let Err(err) = res {
        log::warn!("alerts: Notify failed: {err}");
        *conn = None;
    }
}

/// Nothing to show: the service's output is the notifications it sends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State;

/// Starts the task that monitors battery (every 60 s, when present) and real
/// filesystems (every 5 min), persisting alerted levels and sending alerts
/// through `org.freedesktop.Notifications`. For the bar's `services!` list,
/// subscribed only while settings.json `rust_owns` lists the `alerts` piece
/// (docs/pieces.md): dropping the receiver stops the task (otherwise the QML
/// SystemAlerts would alert too, and each alert arrive twice).
pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State);
    tokio::spawn(async move {
        tokio::select! {
            () = tx.closed() => {}
            () = run() => {}
        }
    });
    rx
}

async fn run() {
    {
        let path = state_path();
        let initial = load_state(&path);
        let mut battery = Battery::new(initial.bat);
        let mut disks = Disks::new(initial.disk);
        let bat_dir = find_battery_dir_in(Path::new("/sys/class/power_supply"));
        let mut conn: Option<zbus::Connection> = None;

        let mut bat_tick = bat_dir.as_ref().map(|_| {
            let mut iv = tokio::time::interval(BAT_INTERVAL);
            iv.set_missed_tick_behavior(MissedTickBehavior::Delay);
            iv
        });
        let mut disk_tick = tokio::time::interval(DISK_INTERVAL);
        disk_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = async {
                    match bat_tick.as_mut() {
                        Some(iv) => { iv.tick().await; }
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    if let Some(dir) = bat_dir.as_deref()
                        && let Some((cap, status)) = read_battery(dir)
                    {
                        let before = battery.alerted;
                        let alert = battery.on_reading(cap, &status);
                        if battery.alerted != before {
                            save_state(&path, &PersistedState { disk: disks.alerted.clone(), bat: battery.alerted });
                        }
                        if let Some(alert) = alert {
                            deliver(&mut conn, &alert).await;
                        }
                    }
                }
                _ = disk_tick.tick() => {
                    let mounts = tokio::task::spawn_blocking(read_mounts).await.unwrap_or_default();
                    let before = disks.alerted.clone();
                    let alerts = disks.on_reading(&mounts);
                    if disks.alerted != before {
                        save_state(&path, &PersistedState { disk: disks.alerted.clone(), bat: battery.alerted });
                    }
                    for alert in alerts {
                        deliver(&mut conn, &alert).await;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB_U64: u64 = 1024 * 1024 * 1024;

    fn mount(device: &str, dev_id: u64, mount_point: &str, size_gib: f64, avail_gib: f64, used_pct: u8) -> Mount {
        Mount {
            device: device.to_string(),
            dev_id,
            mount_point: mount_point.to_string(),
            size_bytes: (size_gib * GIB) as u64,
            avail_bytes: (avail_gib * GIB) as u64,
            used_pct,
        }
    }

    #[test]
    fn battery_each_threshold_once_per_discharge() {
        let mut bat = Battery::default();

        // Above warn: quiet.
        assert_eq!(bat.on_reading(21, "Discharging"), None);
        assert_eq!(bat.alerted, BAT_UNALERTED);

        // 20%: normal alert.
        let a = bat.on_reading(20, "Discharging").expect("warn at 20%");
        assert_eq!(a.summary, "Battery at 20%");
        assert_eq!(a.body, "Consider plugging in the charger.");
        assert!(!a.critical);
        assert_eq!(a.icon, "battery-low");
        assert_eq!(a.urgency(), 1);
        assert_eq!(a.timeout_ms(), 10_000);
        assert_eq!(bat.alerted, 20);

        // Staying in warn band: silent.
        assert_eq!(bat.on_reading(15, "Discharging"), None);
        assert_eq!(bat.on_reading(11, "Discharging"), None);

        // 10%: critical alert.
        let a = bat.on_reading(10, "Discharging").expect("critical at 10%");
        assert_eq!(a.summary, "Battery at 10%");
        assert_eq!(a.body, "Plug in the charger soon.");
        assert!(a.critical);
        assert_eq!(a.icon, "battery-caution");
        assert_eq!(a.urgency(), 2);
        assert_eq!(a.timeout_ms(), 30_000);
        assert_eq!(bat.alerted, 10);

        // Staying in critical band: silent.
        assert_eq!(bat.on_reading(6, "Discharging"), None);

        // 5%: emergency critical alert.
        let a = bat.on_reading(5, "Discharging").expect("emergency at 5%");
        assert_eq!(a.summary, "Battery at 5%");
        assert_eq!(a.body, "Plug in now — the laptop will shut down soon.");
        assert!(a.critical);
        assert_eq!(a.icon, "battery-caution");
        assert_eq!(a.timeout_ms(), 30_000);
        assert_eq!(bat.alerted, 5);

        // Below 5%: still silent.
        assert_eq!(bat.on_reading(3, "Discharging"), None);
    }

    #[test]
    fn battery_rearms_on_charging_and_above_25() {
        let mut bat = Battery::default();
        assert!(bat.on_reading(19, "Discharging").is_some());
        assert_eq!(bat.alerted, 20);

        // Plugging in re-arms.
        assert_eq!(bat.on_reading(19, "Charging"), None);
        assert_eq!(bat.alerted, BAT_UNALERTED);

        // Unplugging after charging fires again.
        let a = bat.on_reading(19, "Discharging").expect("fires after re-arm");
        assert_eq!(a.summary, "Battery at 19%");
        assert_eq!(bat.alerted, 20);

        // At 25% (not strictly above 25): still armed at 20, does not re-arm.
        assert_eq!(bat.on_reading(25, "Discharging"), None);
        assert_eq!(bat.alerted, 20);
        assert_eq!(bat.on_reading(18, "Discharging"), None);

        // Above 25% (e.g. charged while suspended): re-arms.
        assert_eq!(bat.on_reading(26, "Discharging"), None);
        assert_eq!(bat.alerted, BAT_UNALERTED);
        let a = bat.on_reading(20, "Discharging").expect("fires after >25% re-arm");
        assert_eq!(a.summary, "Battery at 20%");
    }

    #[test]
    fn battery_charger_pulled_while_already_low() {
        let mut bat = Battery::new(20);

        // Restarting while discharging at 15% does not re-announce.
        assert_eq!(bat.on_reading(15, "Discharging"), None);

        // Plugged in ("Not charging" or "Charging") while low, then unplugged.
        assert_eq!(bat.on_reading(12, "Not charging"), None);
        let a = bat.on_reading(12, "Discharging").expect("alerts when unplugged while low");
        assert_eq!(a.summary, "Battery at 12%");
        assert!(!a.critical);
        // Next reading at same level stays quiet.
        assert_eq!(bat.on_reading(11, "Discharging"), None);

        // Same if already at critical (8%) when unplugged.
        assert_eq!(bat.on_reading(8, "Charging"), None);
        let a = bat.on_reading(8, "Discharging").expect("critical alert on unplug");
        assert_eq!(a.summary, "Battery at 8%");
        assert!(a.critical);
    }

    #[test]
    fn disk_worse_level_fires_again_and_rearms_below_85() {
        let mut disks = Disks::default();

        // 89% with plenty of space: quiet.
        let m = mount("/dev/nvme0n1p2", 1, "/", 500.0, 55.0, 89);
        assert!(disks.on_reading(&[m]).is_empty());

        // 90%: warn.
        let m = mount("/dev/nvme0n1p2", 1, "/", 500.0, 50.0, 90);
        let alerts = disks.on_reading(&[m]);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].summary, "Disk filling up: /");
        assert_eq!(alerts[0].body, "90% used, 50 GB free.");
        assert!(!alerts[0].critical);
        assert_eq!(alerts[0].icon, "drive-harddisk");
        assert_eq!(alerts[0].urgency(), 1);
        assert_eq!(alerts[0].timeout_ms(), 10_000);

        // Still at 92%: silent.
        let m = mount("/dev/nvme0n1p2", 1, "/", 500.0, 40.0, 92);
        assert!(disks.on_reading(&[m]).is_empty());

        // 95%: worse level fires critical.
        let m = mount("/dev/nvme0n1p2", 1, "/", 500.0, 25.0, 95);
        let alerts = disks.on_reading(&[m]);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].summary, "Disk almost full: /");
        assert_eq!(alerts[0].body, "95% used, 25 GB free.");
        assert!(alerts[0].critical);
        assert_eq!(alerts[0].urgency(), 2);
        assert_eq!(alerts[0].timeout_ms(), 30_000);

        // 96%: already critical, silent.
        let m = mount("/dev/nvme0n1p2", 1, "/", 500.0, 20.0, 96);
        assert!(disks.on_reading(&[m]).is_empty());

        // 86%: inside hysteresis band (not < 85), stays armed at critical.
        let m = mount("/dev/nvme0n1p2", 1, "/", 500.0, 70.0, 86);
        assert!(disks.on_reading(&[m]).is_empty());
        assert_eq!(disks.alerted.get("/dev/nvme0n1p2"), Some(&2));
        let m = mount("/dev/nvme0n1p2", 1, "/", 500.0, 25.0, 95);
        assert!(disks.on_reading(&[m]).is_empty());

        // 84%: below 85% and above floor -> re-arms!
        let m = mount("/dev/nvme0n1p2", 1, "/", 500.0, 80.0, 84);
        assert!(disks.on_reading(&[m]).is_empty());
        assert!(!disks.alerted.contains_key("/dev/nvme0n1p2"));

        // Back to 90%: alerts again.
        let m = mount("/dev/nvme0n1p2", 1, "/", 500.0, 50.0, 90);
        let alerts = disks.on_reading(&[m]);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].summary, "Disk filling up: /");
    }

    #[test]
    fn disk_two_mounts_on_one_device_alert_once() {
        let mut disks = Disks::default();

        // Btrfs subvolumes: same backing device, different st_dev ids.
        let root = mount("/dev/nvme0n1p2", 38, "/", 500.0, 4.2, 92);
        let home = mount("/dev/nvme0n1p2", 57, "/home", 500.0, 4.2, 92);
        let alerts = disks.on_reading(&[root, home]);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].summary, "Disk almost full: /");
        assert_eq!(alerts[0].body, "92% used, 4.2 GB free.");

        // Same st_dev mounted via two device paths (e.g. symlink / bind mount).
        let a = mount("/dev/sda1", 2049, "/mnt/a", 200.0, 15.0, 91);
        let b = mount("/dev/disk/by-uuid/1234", 2049, "/mnt/b", 200.0, 15.0, 91);
        let alerts = disks.on_reading(&[a, b]);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].summary, "Disk filling up: /mnt/a");
    }

    #[test]
    fn disk_small_fs_floor_scaling() {
        let mut disks = Disks::default();

        // 4 GiB /boot with 3.6 GiB free (10% used): floor is 5% of 4 GiB = 0.2 GiB,
        // NOT 5 GiB — must NOT alert.
        let boot_ok = mount("/dev/nvme0n1p1", 66306, "/boot", 4.0, 3.6, 10);
        assert!(disks.on_reading(&[boot_ok]).is_empty());

        // 4 GiB /boot with 0.16 GiB free (< 0.2 GiB floor): critical even if pct < 95.
        let boot_low = mount("/dev/nvme0n1p1", 66306, "/boot", 4.0, 0.16, 92);
        let alerts = disks.on_reading(&[boot_low]);
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].critical);
        assert_eq!(alerts[0].summary, "Disk almost full: /boot");
        assert_eq!(alerts[0].body, "92% used, 0.2 GB free.");

        // Large disk (500 GiB): floor caps at 5 GiB (5% would be 25 GiB).
        // 10 GiB free at 88% used must NOT alert.
        let big_ok = mount("/dev/nvme0n1p2", 38, "/", 500.0, 10.0, 88);
        assert!(disks.on_reading(&[big_ok]).is_empty());

        // 4.5 GiB free at 88% used (< 5 GiB floor): critical!
        let big_low = mount("/dev/nvme0n1p2", 38, "/", 500.0, 4.5, 88);
        let alerts = disks.on_reading(&[big_low]);
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].critical);
        assert_eq!(alerts[0].body, "88% used, 4.5 GB free.");
    }

    #[test]
    fn persisted_state_round_trip() {
        let mut state = PersistedState { bat: 20, disk: BTreeMap::new() };
        state.disk.insert("/dev/nvme0n1p2".into(), 1);
        state.disk.insert("/dev/sda1".into(), 2);

        let json = serde_json::to_string(&state).expect("serialize");
        let parsed: PersistedState = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, state);

        // Compatible with QML-written JSON (keys `disk` and `bat`, trailing newline).
        let qml = "{\"disk\":{\"/dev/nvme0n1p2\":1},\"bat\":10}\n";
        let from_qml: PersistedState = serde_json::from_str(qml).expect("parse QML JSON");
        assert_eq!(from_qml.bat, 10);
        assert_eq!(from_qml.disk.get("/dev/nvme0n1p2"), Some(&1));

        // Partial/empty JSON falls back to unalerted defaults.
        let empty: PersistedState = serde_json::from_str("{}").expect("empty object");
        assert_eq!(empty.bat, BAT_UNALERTED);
        assert!(empty.disk.is_empty());
    }

    #[test]
    fn mounts_parsing_filters_and_unescapes() {
        let sample = "\
/dev/nvme0n1p2 / btrfs rw,subvol=/@ 0 0
tmpfs /tmp tmpfs rw 0 0
devtmpfs /dev devtmpfs rw 0 0
efivarfs /sys/firmware/efi/efivars efivarfs rw 0 0
overlay /var/lib/docker/overlay2/abc overlay rw 0 0
/dev/loop0 /snap/foo squashfs ro 0 0
portal /run/user/1000/doc fuse.portal rw 0 0
gvfsd-fuse /run/user/1000/gvfs fuse.gvfsd-fuse rw 0 0
proc /proc proc rw 0 0
/dev/sdb1 /media/My\\040Drive\\1341 ext4 rw 0 0
";
        let parsed = parse_mounts(sample);
        assert_eq!(
            parsed,
            vec![
                ("/dev/nvme0n1p2".to_string(), "/".to_string()),
                ("/dev/sdb1".to_string(), "/media/My Drive\\1".to_string()),
            ]
        );
    }

    #[test]
    fn used_percent_matches_df_ceiling() {
        // Real numbers from `/` and `/boot`.
        assert_eq!(used_percent(249_004_707, 151_542_245, 140_925_154), 41);
        assert_eq!(used_percent(1_046_526, 898_214, 898_214), 15);
        assert_eq!(used_percent(GIB_U64, 0, 0), 100);
        assert_eq!(used_percent(100, 100, 100), 0);
    }
}
