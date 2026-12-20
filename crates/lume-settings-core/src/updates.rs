// SPDX-License-Identifier: GPL-3.0-or-later
//! Software Update service: read-only update checks (`checkupdates`,
//! `flatpak remote-ls --updates`, `fwupdmgr get-updates --json`), reboot-required
//! detection, Snapper Btrfs snapshot detection, cache persistence under
//! `${XDG_CACHE_HOME:-$HOME/.cache}/lumeos/update-status.json`, and Polkit
//! (`pkexec`) invocation of the fixed system helper
//! `/usr/lib/lumeos/lume-update-helper`.
//!
//! Security & safety invariants:
//! - `check_updates()` NEVER runs `pacman -Sy` or mutates the package database.
//! - Privileged upgrades execute ONLY the fixed root-owned, non-writable path
//!   `/usr/lib/lumeos/lume-update-helper` via `pkexec` (never env vars, `$HOME`,
//!   `script_path`, or CWD).
//! - Failed checks mark `check_incomplete = true` and preserve previous cached
//!   items for the failed categories instead of falsely reporting "up to date".
//! - User-level Flatpaks (`flatpak update --user -y`) run as the current user
//!   outside `pkexec` after the privileged system upgrade completes.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

/// Fixed system path for the Polkit-authorized update helper (matches
/// `data/polkit/org.lumeos.update.policy`).
pub const PRIVILEGED_HELPER_PATH: &str = "/usr/lib/lumeos/lume-update-helper";
/// Fixed log file written by the detached `lume-update.service` transient unit.
pub const UPDATE_LOG_PATH: &str = "/var/log/lumeos/update.log";
/// Transient systemd unit name launched by `lume-update-helper --apply`.
pub const UPDATE_UNIT_NAME: &str = "lume-update.service";

const CHECKUPDATES_TIMEOUT: Duration = Duration::from_secs(120);
const FLATPAK_TIMEOUT: Duration = Duration::from_secs(60);
const FWUPD_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UpdateCategory {
    LumeOS,
    System,
    Flatpak,
    Firmware,
}

impl UpdateCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LumeOS => "lumeos",
            Self::System => "system",
            Self::Flatpak => "flatpak",
            Self::Firmware => "firmware",
        }
    }

    pub fn from_str_key(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "lumeos" => Some(Self::LumeOS),
            "system" => Some(Self::System),
            "flatpak" => Some(Self::Flatpak),
            "firmware" => Some(Self::Firmware),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::LumeOS => "LumeOS",
            Self::System => "System",
            Self::Flatpak => "Apps (Flatpak)",
            Self::Firmware => "Firmware",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateItem {
    pub name: String,
    pub current_version: String,
    pub new_version: String,
    pub category: UpdateCategory,
    pub summary: String,
}

impl UpdateItem {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "current_version": self.current_version,
            "new_version": self.new_version,
            "category": self.category.as_str(),
            "summary": self.summary,
        })
    }

    pub fn from_json(v: &Value, default_category: UpdateCategory) -> Option<Self> {
        let obj = v.as_object()?;
        let name = obj.get("name")?.as_str()?.trim().to_string();
        if name.is_empty() {
            return None;
        }
        let current_version = obj
            .get("current_version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let new_version = obj
            .get("new_version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let category = obj
            .get("category")
            .and_then(Value::as_str)
            .and_then(UpdateCategory::from_str_key)
            .unwrap_or(default_category);
        let summary = obj
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        Some(Self { name, current_version, new_version, category, summary })
    }

    /// Formats `"old → new"` when both versions exist, or just `"new"` otherwise.
    pub fn version_display(&self) -> String {
        match (self.current_version.is_empty(), self.new_version.is_empty()) {
            (false, false) => format!("{} → {}", self.current_version, self.new_version),
            (true, false) => self.new_version.clone(),
            (false, true) => self.current_version.clone(),
            (true, true) => String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateReport {
    /// UTC RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SSZ`), empty if never checked.
    pub checked_at: String,
    /// Detected package manager backend (`pacman`, `apt`, `dnf`, `unknown`).
    pub backend: String,
    pub lumeos: Vec<UpdateItem>,
    pub system: Vec<UpdateItem>,
    pub flatpak: Vec<UpdateItem>,
    pub firmware: Vec<UpdateItem>,
    pub reboot_required: bool,
    pub snapper_available: bool,
    /// True when one or more update backends failed or were unavailable.
    pub check_incomplete: bool,
    /// Names of backends that failed during the last check (`"system"`, `"flatpak"`, `"firmware"`).
    pub failed_backends: Vec<String>,
    pub warnings: Vec<String>,
}

impl UpdateReport {
    pub fn total_count(&self) -> usize {
        self.lumeos.len() + self.system.len() + self.flatpak.len() + self.firmware.len()
    }

    /// A system is only reported as up to date when a check succeeded completely
    /// (`!check_incomplete`) and returned zero available updates.
    pub fn is_up_to_date(&self) -> bool {
        self.has_checked() && !self.check_incomplete && self.total_count() == 0
    }

    pub fn has_checked(&self) -> bool {
        !self.checked_at.is_empty()
    }

    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("checked_at".into(), Value::String(self.checked_at.clone()));
        m.insert("backend".into(), Value::String(self.backend.clone()));
        m.insert("lumeos".into(), Value::Array(self.lumeos.iter().map(UpdateItem::to_json).collect()));
        m.insert("system".into(), Value::Array(self.system.iter().map(UpdateItem::to_json).collect()));
        m.insert("flatpak".into(), Value::Array(self.flatpak.iter().map(UpdateItem::to_json).collect()));
        m.insert("firmware".into(), Value::Array(self.firmware.iter().map(UpdateItem::to_json).collect()));
        m.insert("reboot_required".into(), Value::Bool(self.reboot_required));
        m.insert("snapper_available".into(), Value::Bool(self.snapper_available));
        m.insert("check_incomplete".into(), Value::Bool(self.check_incomplete));
        m.insert(
            "failed_backends".into(),
            Value::Array(self.failed_backends.iter().cloned().map(Value::String).collect()),
        );
        m.insert(
            "warnings".into(),
            Value::Array(self.warnings.iter().cloned().map(Value::String).collect()),
        );
        Value::Object(m)
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let parse_items = |key: &str, cat: UpdateCategory| -> Vec<UpdateItem> {
            obj.get(key)
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(|item| UpdateItem::from_json(item, cat)).collect())
                .unwrap_or_default()
        };
        let parse_strings = |key: &str| -> Vec<String> {
            obj.get(key)
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(|w| w.as_str().map(str::to_string)).collect())
                .unwrap_or_default()
        };
        let failed_backends = parse_strings("failed_backends");
        let check_incomplete = obj
            .get("check_incomplete")
            .and_then(Value::as_bool)
            .unwrap_or(!failed_backends.is_empty());
        Some(Self {
            checked_at: obj.get("checked_at").and_then(Value::as_str).unwrap_or("").to_string(),
            backend: obj.get("backend").and_then(Value::as_str).unwrap_or("unknown").to_string(),
            lumeos: parse_items("lumeos", UpdateCategory::LumeOS),
            system: parse_items("system", UpdateCategory::System),
            flatpak: parse_items("flatpak", UpdateCategory::Flatpak),
            firmware: parse_items("firmware", UpdateCategory::Firmware),
            reboot_required: obj.get("reboot_required").and_then(Value::as_bool).unwrap_or(false),
            snapper_available: obj.get("snapper_available").and_then(Value::as_bool).unwrap_or(false),
            check_incomplete,
            failed_backends,
            warnings: parse_strings("warnings"),
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplyOptions {
    pub include_firmware: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SnapshotStatus {
    pub pre: Option<String>,
    pub post: Option<String>,
    pub pre_failed: bool,
    pub post_failed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyResult {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub log: String,
    pub snapshot_pre: Option<String>,
    pub snapshot_post: Option<String>,
    pub snapshot_pre_failed: bool,
    pub snapshot_post_failed: bool,
    pub report: Option<UpdateReport>,
}

/// Preserves previously cached items for any backend listed in `fresh.failed_backends`
/// so a transient check failure never wipes valid cached updates.
pub fn preserve_failed_categories(prev: Option<&UpdateReport>, fresh: &mut UpdateReport) {
    let Some(old) = prev else { return };
    if fresh.failed_backends.iter().any(|b| b == "system") {
        fresh.lumeos = old.lumeos.clone();
        fresh.system = old.system.clone();
    }
    if fresh.failed_backends.iter().any(|b| b == "flatpak") {
        fresh.flatpak = old.flatpak.clone();
    }
    if fresh.failed_backends.iter().any(|b| b == "firmware") {
        fresh.firmware = old.firmware.clone();
    }
}

/// Classifies an Arch/CachyOS package name into `LumeOS` (`lume-*` / `lumeos-*`)
/// or `System`.
pub fn classify_arch_package(name: &str) -> UpdateCategory {
    let lower = name.trim().to_ascii_lowercase();
    if lower == "lumeos" || lower == "lume" || lower.starts_with("lume-") || lower.starts_with("lumeos-") {
        UpdateCategory::LumeOS
    } else {
        UpdateCategory::System
    }
}

/// Parses `checkupdates` stdout (`pkg old -> new`) into `(lumeos, system)`.
pub fn parse_checkupdates(output: &str) -> (Vec<UpdateItem>, Vec<UpdateItem>) {
    let mut lumeos = Vec::new();
    let mut system = Vec::new();
    for raw in output.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once("->") else {
            continue;
        };
        let mut lhs_parts = lhs.split_whitespace();
        let Some(name) = lhs_parts.next() else { continue };
        let Some(current_version) = lhs_parts.next() else { continue };
        let Some(new_version) = rhs.split_whitespace().next() else { continue };
        if name.is_empty() || current_version.is_empty() || new_version.is_empty() {
            continue;
        }
        let category = classify_arch_package(name);
        let item = UpdateItem {
            name: name.to_string(),
            current_version: current_version.to_string(),
            new_version: new_version.to_string(),
            category,
            summary: String::new(),
        };
        match category {
            UpdateCategory::LumeOS => lumeos.push(item),
            _ => system.push(item),
        }
    }
    lumeos.sort_by(|a, b| a.name.cmp(&b.name));
    system.sort_by(|a, b| a.name.cmp(&b.name));
    (lumeos, system)
}

/// Parses `flatpak remote-ls --updates --columns=application,version,branch` output.
pub fn parse_flatpak_updates(output: &str) -> Vec<UpdateItem> {
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    for raw in output.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("Application ID") || trimmed.starts_with("Application\t") {
            continue;
        }
        let (app_id, version, branch) = if raw.contains('\t') {
            let cols: Vec<&str> = raw.split('\t').map(str::trim).collect();
            let app = cols.first().copied().unwrap_or("");
            let ver = cols.get(1).copied().unwrap_or("");
            let br = cols.get(2).copied().unwrap_or("");
            (app, ver, br)
        } else {
            let cols: Vec<&str> = trimmed.split_whitespace().collect();
            let app = cols.first().copied().unwrap_or("");
            let (ver, br) = match cols.len() {
                0 | 1 => ("", ""),
                2 => ("", cols[1]),
                _ => (cols[1], cols[2]),
            };
            (app, ver, br)
        };
        if app_id.is_empty() {
            continue;
        }
        let new_version = if !version.is_empty() {
            version.to_string()
        } else {
            branch.to_string()
        };
        let summary = if !branch.is_empty() {
            format!("Branch {branch}")
        } else {
            String::new()
        };
        if !seen.insert((app_id.to_string(), new_version.clone(), summary.clone())) {
            continue;
        }
        items.push(UpdateItem {
            name: app_id.to_string(),
            current_version: String::new(),
            new_version,
            category: UpdateCategory::Flatpak,
            summary,
        });
    }
    items.sort_by(|a, b| a.name.cmp(&b.name));
    items
}

/// Parses `fwupdmgr get-updates --json` output. Returns an empty list on
/// empty input, non-JSON output, or when no updates are listed.
pub fn parse_fwupdmgr_json(output: &str) -> Vec<UpdateItem> {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return Vec::new();
    };
    let Some(devices) = val.get("Devices").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for dev in devices {
        let Some(releases) = dev.get("Releases").and_then(Value::as_array) else {
            continue;
        };
        let Some(rel) = releases.first() else {
            continue;
        };
        let name = dev
            .get("Name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Device Firmware")
            .to_string();
        let current_version = dev
            .get("Version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let new_version = rel
            .get("Version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if new_version.is_empty() {
            continue;
        }
        let summary = rel
            .get("Summary")
            .or_else(|| rel.get("Description"))
            .and_then(Value::as_str)
            .map(strip_simple_tags)
            .unwrap_or_default();
        items.push(UpdateItem {
            name,
            current_version,
            new_version,
            category: UpdateCategory::Firmware,
            summary,
        });
    }
    items.sort_by(|a, b| a.name.cmp(&b.name));
    items
}

fn strip_simple_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Extracts Snapper status markers emitted by `lume-update-helper`.
pub fn parse_snapshot_markers(log: &str) -> SnapshotStatus {
    let mut status = SnapshotStatus::default();
    for line in log.lines() {
        let trimmed = line.trim();
        if let Some(v) = trimmed.strip_prefix("LUME_SNAPSHOT_PRE=") {
            let v = v.trim();
            if !v.is_empty() {
                status.pre = Some(v.to_string());
            }
        } else if let Some(v) = trimmed.strip_prefix("LUME_SNAPSHOT_POST=") {
            let v = v.trim();
            if !v.is_empty() {
                status.post = Some(v.to_string());
            }
        } else if trimmed == "LUME_SNAPSHOT_PRE_FAILED=1" {
            status.pre_failed = true;
        } else if trimmed == "LUME_SNAPSHOT_POST_FAILED=1" {
            status.post_failed = true;
        }
    }
    status
}

/// Extracts `LUME_UPDATE_RC=<code>` from the update log if present.
pub fn parse_update_rc(log: &str) -> Option<i32> {
    log.lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("LUME_UPDATE_RC=")?.trim().parse::<i32>().ok())
}

/// Translates a non-zero `ApplyResult` into a clear user-facing `(headline, explanation)`.
pub fn classify_apply_failure(result: &ApplyResult) -> (String, String) {
    if result.snapshot_pre_failed || result.exit_code == Some(20) {
        return (
            "Snapshot failed, nothing was changed".to_string(),
            "Snapper could not create a pre-upgrade restore point, so the update was aborted before running pacman."
                .to_string(),
        );
    }
    if result.exit_code == Some(126) {
        return (
            "Authentication cancelled".to_string(),
            "Administrator authentication was dismissed. No changes were made.".to_string(),
        );
    }
    if result.exit_code == Some(127) {
        return (
            "Authentication failed".to_string(),
            "Administrator authorization was not granted.".to_string(),
        );
    }

    let lower = result.log.to_ascii_lowercase();
    if result.log.contains("LUME_PACMAN_LOCKED=stale") {
        return (
            "Stale package database lock".to_string(),
            "Found /var/lib/pacman/db.lck with no running pacman process. Inspect and remove it manually in a terminal before updating."
                .to_string(),
        );
    }
    if result.log.contains("LUME_PACMAN_LOCKED=active") || lower.contains("unable to lock database") {
        return (
            "Another package manager is running".to_string(),
            "The package database is locked by another process. Wait for it to finish and try again."
                .to_string(),
        );
    }
    if lower.contains("conflicting packages")
        || lower.contains("are in conflict")
        || lower.contains("unresolvable package conflicts")
        || lower.contains("could not satisfy dependencies")
        || lower.contains("failed to prepare transaction")
    {
        return (
            "Needs manual resolution in a terminal".to_string(),
            "Pacman encountered a package conflict or dependency choice that cannot be resolved automatically. Run `sudo pacman -Syu` in a terminal."
                .to_string(),
        );
    }

    match result.exit_code {
        Some(code) => (
            "Update did not complete".to_string(),
            format!("The update helper exited with status {code}. Open the log below for details."),
        ),
        None => (
            "Update did not complete".to_string(),
            "Could not run the privileged update helper. Open the log below for details.".to_string(),
        ),
    }
}

/// Detects whether a reboot is required:
/// - Debian/Ubuntu: `/var/run/reboot-required` exists.
/// - Arch/CachyOS: running kernel release (`/proc/sys/kernel/osrelease`) no longer
///   has a matching directory in `/usr/lib/modules` while at least one installed
///   kernel modules directory is present.
pub fn detect_reboot_required_with(uname_release: Option<&str>, modules_dir: &Path, debian_flag: &Path) -> bool {
    if debian_flag.exists() {
        return true;
    }
    let Some(rel) = uname_release.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if !modules_dir.is_dir() {
        return false;
    }
    if modules_dir.join(rel).is_dir() {
        return false;
    }
    std::fs::read_dir(modules_dir)
        .ok()
        .map(|rd| rd.flatten().any(|e| e.path().is_dir()))
        .unwrap_or(false)
}

pub fn detect_reboot_required() -> bool {
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok();
    detect_reboot_required_with(
        release.as_deref(),
        Path::new("/usr/lib/modules"),
        Path::new("/var/run/reboot-required"),
    )
}

/// Pure helper for Snapper availability detection: requires `snapper` binary
/// AND an explicit `root` config file, matching `snapper -c root`.
pub fn detect_snapper_in(configs_dir: &Path, has_bin: bool) -> bool {
    has_bin && configs_dir.join("root").is_file()
}

pub fn detect_snapper_available() -> bool {
    detect_snapper_in(Path::new("/etc/snapper/configs"), command_exists("snapper"))
}

/// Verifies that `path` is a regular file (not a symlink), owned by `expected_uid`,
/// executable, and NOT writable by group or others (`!(mode & 0o022)`), and that
/// its parent directory is likewise owned by `expected_uid` and non-writable by
/// group or others.
pub fn verify_privileged_helper_with_uid(path: &Path, expected_uid: u32) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Update helper {} is unavailable: {e}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("Refusing symlink update helper: {}", path.display()));
    }
    if !meta.file_type().is_file() {
        return Err(format!("Update helper is not a regular file: {}", path.display()));
    }
    if meta.uid() != expected_uid {
        return Err(format!(
            "Refusing update helper {} owned by uid {} (expected uid {expected_uid})",
            path.display(),
            meta.uid()
        ));
    }
    let mode = meta.permissions().mode();
    if (mode & 0o111) == 0 {
        return Err(format!("Update helper {} is not executable", path.display()));
    }
    if (mode & 0o022) != 0 {
        return Err(format!(
            "Refusing group/world-writable update helper {} (mode {:04o})",
            path.display(),
            mode & 0o7777
        ));
    }
    if let Some(parent) = path.parent() {
        let pmeta = std::fs::symlink_metadata(parent)
            .map_err(|e| format!("Cannot stat helper directory {}: {e}", parent.display()))?;
        if pmeta.file_type().is_symlink() || !pmeta.file_type().is_dir() {
            return Err(format!("Invalid helper directory: {}", parent.display()));
        }
        if pmeta.uid() != expected_uid {
            return Err(format!(
                "Refusing helper directory {} owned by uid {} (expected uid {expected_uid})",
                parent.display(),
                pmeta.uid()
            ));
        }
        let pmode = pmeta.permissions().mode();
        if (pmode & 0o022) != 0 {
            return Err(format!(
                "Refusing group/world-writable helper directory {} (mode {:04o})",
                parent.display(),
                pmode & 0o7777
            ));
        }
    }
    Ok(())
}

/// Verifies `/usr/lib/lumeos/lume-update-helper` is root-owned (uid 0),
/// non-symlink, executable, and not group/world-writable.
pub fn verify_privileged_helper(path: &Path) -> Result<(), String> {
    verify_privileged_helper_with_uid(path, 0)
}

/// Returns `true` only when the fixed system helper `/usr/lib/lumeos/lume-update-helper`
/// is installed with safe root ownership and permissions.
pub fn privileged_helper_available() -> bool {
    verify_privileged_helper(Path::new(PRIVILEGED_HELPER_PATH)).is_ok()
}

/// Returns `true` when the detached `lume-update.service` unit is currently active.
pub fn is_update_unit_active() -> bool {
    if !command_exists("systemctl") {
        return false;
    }
    Command::new("systemctl")
        .args(["is-active", "--quiet", UPDATE_UNIT_NAME])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Cache file path: `${XDG_CACHE_HOME:-$HOME/.cache}/lumeos/update-status.json`.
pub fn cache_path() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
            home.join(".cache")
        });
    base.join("lumeos").join("update-status.json")
}

pub fn read_cached_report(path: &Path) -> Option<UpdateReport> {
    let raw = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    UpdateReport::from_json(&val)
}

pub fn write_cached_report(path: &Path, report: &UpdateReport) -> std::io::Result<()> {
    let mut text = serde_json::to_string_pretty(&report.to_json())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    text.push('\n');
    crate::store::write_atomic(path, text.as_bytes())
}

pub fn load_cached_report() -> Option<UpdateReport> {
    read_cached_report(&cache_path())
}

pub fn save_cached_report(report: &UpdateReport) -> std::io::Result<()> {
    write_cached_report(&cache_path(), report)
}

/// Formats a Unix timestamp (seconds since 1970-01-01T00:00:00Z) as UTC RFC 3339.
pub fn format_utc_timestamp(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Parses a UTC RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SSZ`) back to Unix seconds.
pub fn parse_utc_timestamp(ts: &str) -> Option<u64> {
    let s = ts.trim().strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut t = time.split(':');
    let hour: u64 = t.next()?.parse().ok()?;
    let minute: u64 = t.next()?.parse().ok()?;
    let second: u64 = t.next()?.split('.').next()?.parse().ok()?;
    if t.next().is_some() || hour >= 24 || minute >= 60 || second >= 60 {
        return None;
    }

    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    if days < 0 {
        return None;
    }
    Some((days as u64) * 86_400 + hour * 3_600 + minute * 60 + second)
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Human-friendly relative description of `checked_at`.
pub fn format_checked_relative(checked_at: &str, now_unix: u64) -> String {
    let trimmed = checked_at.trim();
    if trimmed.is_empty() {
        return "Never checked".to_string();
    }
    if let Some(then) = parse_utc_timestamp(trimmed)
        && now_unix >= then
    {
        let diff = now_unix - then;
        if diff < 60 {
            return "Just now".to_string();
        }
        if diff < 3_600 {
            let mins = diff / 60;
            return if mins == 1 {
                "1 minute ago".to_string()
            } else {
                format!("{mins} minutes ago")
            };
        }
        if diff < 86_400 {
            let hours = diff / 3_600;
            return if hours == 1 {
                "1 hour ago".to_string()
            } else {
                format!("{hours} hours ago")
            };
        }
        let days = diff / 86_400;
        if days <= 7 {
            return if days == 1 {
                "Yesterday".to_string()
            } else {
                format!("{days} days ago")
            };
        }
    }
    trimmed.replace('T', " ").trim_end_matches('Z').to_string() + " UTC"
}

fn command_exists(bin: &str) -> bool {
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path_var).any(|dir| {
        let p = dir.join(bin);
        std::fs::metadata(&p)
            .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .unwrap_or(false)
    })
}

fn detect_backend() -> &'static str {
    if command_exists("checkupdates") || command_exists("pacman") {
        "pacman"
    } else if command_exists("apt-get") {
        "apt"
    } else if command_exists("dnf") {
        "dnf"
    } else {
        "unknown"
    }
}

struct CmdOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

fn run_command_with_timeout(cmd: &str, args: &[&str], timeout: Duration) -> Result<CmdOutput, String> {
    let mut child = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn {cmd}: {e}"))?;

    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(ref mut r) = out_pipe {
            let _ = r.read_to_string(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(ref mut r) = err_pipe {
            let _ = r.read_to_string(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(_) => break None,
        }
    };

    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok(CmdOutput {
        code: status.and_then(|s| s.code()),
        stdout,
        stderr,
        timed_out,
    })
}

/// Runs a bounded, read-only check for available updates across system packages,
/// Flatpak applications, and firmware, preserving previous cached items for any
/// category whose backend fails.
///
/// NEVER runs `pacman -Sy` or modifies system state.
pub fn check_updates() -> UpdateReport {
    let prev = load_cached_report();
    let backend = detect_backend().to_string();
    let mut warnings = Vec::new();
    let mut failed_backends = Vec::new();
    let mut lumeos = Vec::new();
    let mut system = Vec::new();

    if backend == "pacman" {
        if command_exists("checkupdates") {
            match run_command_with_timeout("checkupdates", &[], CHECKUPDATES_TIMEOUT) {
                Ok(out) if out.timed_out => {
                    failed_backends.push("system".to_string());
                    warnings.push("checkupdates timed out after 120s.".to_string());
                }
                Ok(out) => {
                    let code = out.code.unwrap_or(-1);
                    if code == 0 {
                        let (l, s) = parse_checkupdates(&out.stdout);
                        lumeos = l;
                        system = s;
                    } else if code != 2 {
                        failed_backends.push("system".to_string());
                        let err = out.stderr.trim();
                        warnings.push(if err.is_empty() {
                            format!("checkupdates exited with status {code}.")
                        } else {
                            format!("checkupdates failed: {err}")
                        });
                    }
                }
                Err(e) => {
                    failed_backends.push("system".to_string());
                    warnings.push(e);
                }
            }
        } else {
            failed_backends.push("system".to_string());
            warnings.push(
                "pacman-contrib (checkupdates) is not installed; system package updates could not be checked safely."
                    .to_string(),
            );
        }
    }

    let mut flatpak = Vec::new();
    if command_exists("flatpak") {
        match run_command_with_timeout(
            "flatpak",
            &["remote-ls", "--updates", "--columns=application,version,branch"],
            FLATPAK_TIMEOUT,
        ) {
            Ok(out) if out.timed_out => {
                failed_backends.push("flatpak".to_string());
                warnings.push("Flatpak update check timed out after 60s.".to_string());
            }
            Ok(out) if out.code == Some(0) => {
                flatpak = parse_flatpak_updates(&out.stdout);
            }
            Ok(out) => {
                let err = out.stderr.trim();
                if !err.contains("No remote refs found") {
                    failed_backends.push("flatpak".to_string());
                    warnings.push(if err.is_empty() {
                        format!("Flatpak update check exited with status {:?}.", out.code)
                    } else {
                        format!("Flatpak update check failed: {err}")
                    });
                }
            }
            Err(e) => {
                failed_backends.push("flatpak".to_string());
                warnings.push(e);
            }
        }
    }

    let mut firmware = Vec::new();
    if command_exists("fwupdmgr") {
        match run_command_with_timeout("fwupdmgr", &["get-updates", "--json"], FWUPD_TIMEOUT) {
            Ok(out) if out.timed_out => {
                failed_backends.push("firmware".to_string());
                warnings.push("Firmware update check timed out after 60s.".to_string());
            }
            Ok(out) => {
                let code = out.code.unwrap_or(-1);
                if code == 0 {
                    firmware = parse_fwupdmgr_json(&out.stdout);
                } else if code != 2 {
                    let err = out.stderr.trim();
                    if !err.to_ascii_lowercase().contains("no updates") {
                        failed_backends.push("firmware".to_string());
                        warnings.push(if err.is_empty() {
                            format!("Firmware check exited with status {code}.")
                        } else {
                            format!("Firmware check failed: {err}")
                        });
                    }
                }
            }
            Err(e) => {
                failed_backends.push("firmware".to_string());
                warnings.push(e);
            }
        }
    }

    let mut report = UpdateReport {
        checked_at: format_utc_timestamp(now_unix_secs()),
        backend,
        lumeos,
        system,
        flatpak,
        firmware,
        reboot_required: detect_reboot_required(),
        snapper_available: detect_snapper_available(),
        check_incomplete: !failed_backends.is_empty(),
        failed_backends,
        warnings,
    };
    preserve_failed_categories(prev.as_ref(), &mut report);

    if let Err(e) = save_cached_report(&report) {
        log::warn!("failed to write update cache: {e}");
    }
    report
}

fn spawn_and_stream(
    mut cmd: Command,
    on_line: &mut impl FnMut(&str),
) -> Result<(Option<i32>, String), String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn command: {e}"))?;

    let (tx, rx) = mpsc::channel::<String>();
    let out_handle = child.stdout.take().map(|stdout| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        })
    });
    let err_handle = child.stderr.take().map(|stderr| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        })
    });
    drop(tx);

    let mut combined = String::new();
    for line in rx {
        on_line(&line);
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&line);
    }

    if let Some(h) = out_handle {
        let _ = h.join();
    }
    if let Some(h) = err_handle {
        let _ = h.join();
    }
    let status = child
        .wait()
        .map_err(|e| format!("Failed waiting for command: {e}"))?;
    Ok((status.code(), combined))
}

/// Follows `/var/log/lumeos/update.log` line-by-line while `lume-update.service`
/// runs detached under systemd, returning the accumulated log and parsed `LUME_UPDATE_RC`.
pub fn follow_detached_update_log(
    log_path: &Path,
    on_line: &mut impl FnMut(&str),
) -> (String, Option<i32>) {
    let mut combined = String::new();
    let mut offset: u64 = 0;
    let mut idle_ticks = 0u32;

    loop {
        if let Ok(mut file) = File::open(log_path) {
            if file.seek(SeekFrom::Start(offset)).is_ok() {
                let mut reader = BufReader::new(file);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line) {
                    if n == 0 {
                        break;
                    }
                    offset += n as u64;
                    let clean = line.trim_end_matches(['\r', '\n']);
                    on_line(clean);
                    if !combined.is_empty() {
                        combined.push('\n');
                    }
                    combined.push_str(clean);
                    line.clear();
                }
            }
        }

        if let Some(rc) = parse_update_rc(&combined) {
            return (combined, Some(rc));
        }

        if !is_update_unit_active() {
            idle_ticks += 1;
            // Give the unit a brief moment to flush its final line before stopping.
            if idle_ticks >= 6 {
                let rc = parse_update_rc(&combined);
                return (combined, rc);
            }
        } else {
            idle_ticks = 0;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Updates user-installed Flatpak applications outside `pkexec` (as the current user).
fn run_user_flatpak_update(on_line: &mut impl FnMut(&str)) -> (bool, String) {
    if !command_exists("flatpak") {
        return (true, String::new());
    }
    let Ok(remotes_out) = Command::new("flatpak")
        .args(["remotes", "--user", "--columns=name"])
        .stdin(Stdio::null())
        .output()
    else {
        return (true, String::new());
    };
    if !remotes_out.status.success() || String::from_utf8_lossy(&remotes_out.stdout).trim().is_empty() {
        return (true, String::new());
    }
    on_line("Updating user Flatpak applications...");
    let mut cmd = Command::new("flatpak");
    cmd.args(["update", "--user", "-y"]);
    match spawn_and_stream(cmd, on_line) {
        Ok((code, log)) => (code == Some(0), log),
        Err(e) => {
            on_line(&e);
            (false, e)
        }
    }
}

/// Applies updates via `pkexec /usr/lib/lumeos/lume-update-helper --apply`,
/// streaming output line-by-line (including following the detached systemd unit
/// log when active) and running user Flatpak updates afterwards.
pub fn apply_updates_streaming(
    opts: ApplyOptions,
    mut on_line: impl FnMut(&str),
) -> ApplyResult {
    let helper = Path::new(PRIVILEGED_HELPER_PATH);
    if let Err(err) = verify_privileged_helper(helper) {
        on_line(&err);
        return ApplyResult {
            success: false,
            exit_code: None,
            log: err,
            snapshot_pre: None,
            snapshot_post: None,
            snapshot_pre_failed: false,
            snapshot_post_failed: false,
            report: None,
        };
    }

    let mut helper_args = vec!["--apply"];
    if opts.include_firmware {
        helper_args.push("--include-firmware");
    }

    let is_root = unsafe { libc::geteuid() } == 0;
    let cmd = if is_root {
        let mut c = Command::new(helper);
        c.args(&helper_args);
        c
    } else {
        let mut c = Command::new("pkexec");
        c.arg(helper);
        c.args(&helper_args);
        c
    };

    let (mut exit_code, mut combined) = match spawn_and_stream(cmd, &mut on_line) {
        Ok(res) => res,
        Err(e) => {
            on_line(&e);
            return ApplyResult {
                success: false,
                exit_code: None,
                log: e,
                snapshot_pre: None,
                snapshot_post: None,
                snapshot_pre_failed: false,
                snapshot_post_failed: false,
                report: None,
            };
        }
    };

    if exit_code == Some(0)
        && (combined.contains("LUME_UPDATE_DETACHED=1") || combined.contains("LUME_UPDATE_ALREADY_RUNNING=1"))
    {
        let (unit_log, unit_rc) = follow_detached_update_log(Path::new(UPDATE_LOG_PATH), &mut on_line);
        if !unit_log.is_empty() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&unit_log);
        }
        exit_code = unit_rc.or(Some(1));
    }

    finalize_apply(exit_code, combined, &mut on_line)
}

/// Attaches to an already-running detached `lume-update.service` without re-invoking `pkexec`.
pub fn attach_active_update_streaming(mut on_line: impl FnMut(&str)) -> ApplyResult {
    let (log, rc) = follow_detached_update_log(Path::new(UPDATE_LOG_PATH), &mut on_line);
    finalize_apply(rc, log, &mut on_line)
}

fn finalize_apply(
    exit_code: Option<i32>,
    mut combined: String,
    on_line: &mut impl FnMut(&str),
) -> ApplyResult {
    let mut success = exit_code == Some(0);
    if success {
        let (fp_ok, fp_log) = run_user_flatpak_update(on_line);
        if !fp_log.is_empty() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&fp_log);
        }
        if !fp_ok {
            success = false;
        }
    }

    let snaps = parse_snapshot_markers(&combined);
    let report = if success { Some(check_updates()) } else { None };
    ApplyResult {
        success,
        exit_code,
        log: combined.trim().to_string(),
        snapshot_pre: snaps.pre,
        snapshot_post: snaps.post,
        snapshot_pre_failed: snaps.pre_failed || exit_code == Some(20),
        snapshot_post_failed: snaps.post_failed,
        report,
    }
}

/// Non-streaming convenience wrapper over [`apply_updates_streaming`].
pub fn apply_updates(opts: ApplyOptions) -> ApplyResult {
    apply_updates_streaming(opts, |_| {})
}

/// Requests an orderly system restart via `systemctl reboot`.
pub fn reboot_system() -> Result<(), String> {
    let out = Command::new("systemctl")
        .arg("reboot")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Failed to run systemctl reboot: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("systemctl reboot failed with status {:?}", out.status.code())
        } else {
            err
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    fn tmpdir(tag: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("lume-updates-{tag}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn classifies_lume_and_system_packages() {
        assert_eq!(classify_arch_package("lume-comp"), UpdateCategory::LumeOS);
        assert_eq!(classify_arch_package("lume-settings"), UpdateCategory::LumeOS);
        assert_eq!(classify_arch_package("lumeos-meta"), UpdateCategory::LumeOS);
        assert_eq!(classify_arch_package("lumeos"), UpdateCategory::LumeOS);
        assert_eq!(classify_arch_package("Lume-Bar"), UpdateCategory::LumeOS);
        assert_eq!(classify_arch_package("linux-cachyos"), UpdateCategory::System);
        assert_eq!(classify_arch_package("mesa"), UpdateCategory::System);
        assert_eq!(classify_arch_package("illuminate"), UpdateCategory::System);
    }

    #[test]
    fn parses_checkupdates_and_splits_categories() {
        let raw = "\
# comment ignored
mesa 1:24.3.3-1 -> 1:24.3.4-1
lume-comp 0.4.1-1 -> 0.4.2-1
linux-cachyos 6.13.1-1 -> 6.13.2-1
lumeos-themes 1.0.0-1 -> 1.0.1-1
malformed line without arrow
";
        let (lumeos, system) = parse_checkupdates(raw);
        assert_eq!(lumeos.len(), 2);
        assert_eq!(lumeos[0].name, "lume-comp");
        assert_eq!(lumeos[0].current_version, "0.4.1-1");
        assert_eq!(lumeos[0].new_version, "0.4.2-1");
        assert_eq!(lumeos[0].category, UpdateCategory::LumeOS);
        assert_eq!(lumeos[1].name, "lumeos-themes");

        assert_eq!(system.len(), 2);
        assert_eq!(system[0].name, "linux-cachyos");
        assert_eq!(system[1].name, "mesa");
        assert_eq!(system[1].version_display(), "1:24.3.3-1 → 1:24.3.4-1");
    }

    #[test]
    fn parses_empty_checkupdates() {
        let (lumeos, system) = parse_checkupdates("\n   \n");
        assert!(lumeos.is_empty());
        assert!(system.is_empty());
    }

    #[test]
    fn parses_flatpak_updates_tabs_and_empty_version() {
        let raw = "\
Application ID\tVersion\tBranch
org.mozilla.firefox\t134.0.1\tstable
org.freedesktop.Platform\t\t24.08
org.mozilla.firefox\t134.0.1\tstable
com.spotify.Client  1.2.50  stable
";
        let items = parse_flatpak_updates(raw);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].name, "com.spotify.Client");
        assert_eq!(items[0].new_version, "1.2.50");
        assert_eq!(items[0].summary, "Branch stable");
        assert_eq!(items[1].name, "org.freedesktop.Platform");
        assert_eq!(items[1].new_version, "24.08");
        assert_eq!(items[1].summary, "Branch 24.08");
        assert_eq!(items[2].name, "org.mozilla.firefox");
        assert_eq!(items[2].new_version, "134.0.1");
        assert_eq!(items[2].category, UpdateCategory::Flatpak);
    }

    #[test]
    fn parses_fwupdmgr_json_and_handles_empty_or_invalid() {
        assert!(parse_fwupdmgr_json("").is_empty());
        assert!(parse_fwupdmgr_json("not json").is_empty());
        assert!(parse_fwupdmgr_json(r#"{"Devices": []}"#).is_empty());

        let sample = r#"{
            "Devices": [
                {
                    "Name": "System Firmware",
                    "Version": "1.0.2",
                    "Releases": [
                        {
                            "Version": "1.0.4",
                            "Summary": "<p>Security &amp; stability fixes</p>"
                        }
                    ]
                },
                {
                    "Name": "UpToDate Device",
                    "Version": "2.0.0",
                    "Releases": []
                }
            ]
        }"#;
        let items = parse_fwupdmgr_json(sample);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "System Firmware");
        assert_eq!(items[0].current_version, "1.0.2");
        assert_eq!(items[0].new_version, "1.0.4");
        assert_eq!(items[0].category, UpdateCategory::Firmware);
        assert_eq!(items[0].summary, "Security &amp; stability fixes");
    }

    #[test]
    fn detects_reboot_required_for_arch_and_debian() {
        let d = tmpdir("reboot");
        let mods = d.join("modules");
        let deb = d.join("reboot-required");
        std::fs::create_dir_all(mods.join("6.13.1-cachyos")).unwrap();

        assert!(!detect_reboot_required_with(Some("6.13.1-cachyos"), &mods, &deb));
        assert!(detect_reboot_required_with(Some("6.12.9-cachyos"), &mods, &deb));

        std::fs::write(&deb, "*** System restart required ***\n").unwrap();
        assert!(detect_reboot_required_with(Some("6.13.1-cachyos"), &mods, &deb));

        let empty_mods = d.join("empty-mods");
        std::fs::create_dir_all(&empty_mods).unwrap();
        let no_deb = d.join("no-flag");
        assert!(!detect_reboot_required_with(Some("6.13.1-cachyos"), &empty_mods, &no_deb));

        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn detects_snapper_requires_explicit_root_config() {
        let d = tmpdir("snapper");
        assert!(!detect_snapper_in(&d, false));
        assert!(!detect_snapper_in(&d, true));
        // Non-root config alone is NOT enough because helper invokes `snapper -c root`.
        std::fs::write(d.join("home"), "SUBVOLUME=\"/home\"\n").unwrap();
        assert!(!detect_snapper_in(&d, true));
        std::fs::write(d.join("root"), "SUBVOLUME=\"/\"\n").unwrap();
        assert!(detect_snapper_in(&d, true));
        assert!(!detect_snapper_in(&d, false));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn verifies_privileged_helper_ownership_mode_and_no_symlinks() {
        let d = tmpdir("priv-helper");
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        let uid = std::fs::metadata(&d).unwrap().uid();
        let helper = d.join("lume-update-helper");
        std::fs::write(&helper, "#!/bin/sh\n").unwrap();

        // Non-executable rejected.
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(verify_privileged_helper_with_uid(&helper, uid).is_err());

        // Group-writable rejected.
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert!(verify_privileged_helper_with_uid(&helper, uid).is_err());

        // World-writable rejected.
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o757)).unwrap();
        assert!(verify_privileged_helper_with_uid(&helper, uid).is_err());

        // Safe 0755 with matching owner accepted.
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(verify_privileged_helper_with_uid(&helper, uid).is_ok());

        // Wrong owner rejected (unless test runs as uid 0, use uid + 1).
        assert!(verify_privileged_helper_with_uid(&helper, uid.wrapping_add(1)).is_err());

        // Symlink rejected even if target is 0755.
        let link = d.join("link-helper");
        std::os::unix::fs::symlink(&helper, &link).unwrap();
        assert!(verify_privileged_helper_with_uid(&link, uid).is_err());

        // Writable parent directory rejected.
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert!(verify_privileged_helper_with_uid(&helper, uid).is_err());
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();

        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn incomplete_check_never_reports_up_to_date_and_preserves_cache() {
        let prev = UpdateReport {
            checked_at: "2026-12-20T18:00:00Z".into(),
            backend: "pacman".into(),
            lumeos: vec![UpdateItem {
                name: "lume-comp".into(),
                current_version: "0.4.1-1".into(),
                new_version: "0.4.2-1".into(),
                category: UpdateCategory::LumeOS,
                summary: String::new(),
            }],
            system: vec![UpdateItem {
                name: "mesa".into(),
                current_version: "24.3.3-1".into(),
                new_version: "24.3.4-1".into(),
                category: UpdateCategory::System,
                summary: String::new(),
            }],
            flatpak: vec![UpdateItem {
                name: "org.mozilla.firefox".into(),
                current_version: String::new(),
                new_version: "134.0.1".into(),
                category: UpdateCategory::Flatpak,
                summary: "Branch stable".into(),
            }],
            ..Default::default()
        };

        let mut fresh = UpdateReport {
            checked_at: "2026-12-20T19:00:00Z".into(),
            backend: "pacman".into(),
            check_incomplete: true,
            failed_backends: vec!["system".into()],
            warnings: vec!["checkupdates failed".into()],
            ..Default::default()
        };
        assert!(!fresh.is_up_to_date());
        preserve_failed_categories(Some(&prev), &mut fresh);
        assert_eq!(fresh.lumeos.len(), 1);
        assert_eq!(fresh.system.len(), 1);
        assert!(fresh.flatpak.is_empty());
        assert!(!fresh.is_up_to_date());
    }

    #[test]
    fn cache_roundtrip_preserves_full_report() {
        let d = tmpdir("cache");
        let path = d.join("update-status.json");
        let report = UpdateReport {
            checked_at: "2026-12-20T18:56:42Z".into(),
            backend: "pacman".into(),
            lumeos: vec![UpdateItem {
                name: "lume-comp".into(),
                current_version: "0.4.1-1".into(),
                new_version: "0.4.2-1".into(),
                category: UpdateCategory::LumeOS,
                summary: "Compositor fixes".into(),
            }],
            system: vec![UpdateItem {
                name: "mesa".into(),
                current_version: "24.3.3-1".into(),
                new_version: "24.3.4-1".into(),
                category: UpdateCategory::System,
                summary: String::new(),
            }],
            flatpak: vec![UpdateItem {
                name: "org.mozilla.firefox".into(),
                current_version: String::new(),
                new_version: "134.0.1".into(),
                category: UpdateCategory::Flatpak,
                summary: "Branch stable".into(),
            }],
            firmware: vec![UpdateItem {
                name: "System Firmware".into(),
                current_version: "1.0.2".into(),
                new_version: "1.0.4".into(),
                category: UpdateCategory::Firmware,
                summary: "BIOS update".into(),
            }],
            reboot_required: true,
            snapper_available: true,
            check_incomplete: true,
            failed_backends: vec!["firmware".into()],
            warnings: vec!["example warning".into()],
        };

        write_cached_report(&path, &report).unwrap();
        let loaded = read_cached_report(&path).expect("cached report must roundtrip");
        assert_eq!(loaded, report);
        assert_eq!(loaded.total_count(), 4);
        assert!(!loaded.is_up_to_date());

        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn utc_timestamp_roundtrip_and_relative_formatting() {
        let ts = format_utc_timestamp(0);
        assert_eq!(ts, "1970-01-01T00:00:00Z");
        assert_eq!(parse_utc_timestamp(&ts), Some(0));

        let sample = "2026-12-20T18:56:42Z";
        let unix = parse_utc_timestamp(sample).expect("parse valid timestamp");
        assert_eq!(format_utc_timestamp(unix), sample);

        assert_eq!(format_checked_relative(sample, unix + 10), "Just now");
        assert_eq!(format_checked_relative(sample, unix + 60), "1 minute ago");
        assert_eq!(format_checked_relative(sample, unix + 300), "5 minutes ago");
        assert_eq!(format_checked_relative(sample, unix + 7200), "2 hours ago");
        assert_eq!(format_checked_relative(sample, unix + 86400), "Yesterday");
        assert_eq!(format_checked_relative("", unix), "Never checked");
    }

    #[test]
    fn parses_snapshot_and_rc_markers() {
        let log = "Creating pre snapshot...\nLUME_SNAPSHOT_PRE=42\nLUME_SNAPSHOT_POST_FAILED=1\nLUME_UPDATE_RC=0\n";
        let s = parse_snapshot_markers(log);
        assert_eq!(s.pre.as_deref(), Some("42"));
        assert_eq!(s.post, None);
        assert!(!s.pre_failed);
        assert!(s.post_failed);
        assert_eq!(parse_update_rc(log), Some(0));

        let pre_fail = "LUME_SNAPSHOT_PRE_FAILED=1\nLUME_UPDATE_RC=20\n";
        let s2 = parse_snapshot_markers(pre_fail);
        assert!(s2.pre_failed);
        assert_eq!(parse_update_rc(pre_fail), Some(20));
    }

    #[test]
    fn classifies_apply_failure_reasons() {
        let mk = |code: Option<i32>, log: &str, pre_failed: bool| ApplyResult {
            success: false,
            exit_code: code,
            log: log.into(),
            snapshot_pre: None,
            snapshot_post: None,
            snapshot_pre_failed: pre_failed,
            snapshot_post_failed: false,
            report: None,
        };

        let (h, _) = classify_apply_failure(&mk(Some(20), "LUME_SNAPSHOT_PRE_FAILED=1", true));
        assert_eq!(h, "Snapshot failed, nothing was changed");

        let (h, _) = classify_apply_failure(&mk(Some(126), "", false));
        assert_eq!(h, "Authentication cancelled");

        let (h, _) = classify_apply_failure(&mk(Some(1), "error: unable to lock database", false));
        assert_eq!(h, "Another package manager is running");

        let (h, _) = classify_apply_failure(&mk(Some(1), "LUME_PACMAN_LOCKED=stale", false));
        assert_eq!(h, "Stale package database lock");

        let (h, _) = classify_apply_failure(&mk(Some(1), "error: unresolvable package conflicts detected", false));
        assert_eq!(h, "Needs manual resolution in a terminal");
    }

    #[test]
    fn follows_detached_log_file_until_rc() {
        let d = tmpdir("detached-log");
        let path = d.join("update.log");
        std::fs::write(&path, "LUME_SNAPSHOT_PRE=10\nRunning pacman...\nLUME_SNAPSHOT_POST=11\nLUME_UPDATE_RC=0\n")
            .unwrap();
        let mut lines = Vec::new();
        let (log, rc) = follow_detached_update_log(&path, &mut |l| lines.push(l.to_string()));
        assert_eq!(rc, Some(0));
        assert_eq!(lines.len(), 4);
        assert!(log.contains("LUME_SNAPSHOT_POST=11"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
