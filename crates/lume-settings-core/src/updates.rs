// SPDX-License-Identifier: GPL-3.0-or-later
//! Software Update service: read-only update checks (`checkupdates`,
//! `flatpak remote-ls --updates`, `fwupdmgr get-updates --json`), reboot-required
//! detection, Snapper Btrfs snapshot detection, cache persistence under
//! `${XDG_CACHE_HOME:-$HOME/.cache}/lumeos/update-status.json`, and Polkit
//! (`pkexec`) invocation of `lume-update-helper`.
//!
//! Safety invariants:
//! - `check_updates()` NEVER runs `pacman -Sy` or mutates the package database.
//! - Applying updates delegates exclusively to `lume-update-helper --apply`
//!   via `pkexec`, which enforces full system upgrades (`pacman -Syu`) and
//!   never performs partial upgrades.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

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
    pub warnings: Vec<String>,
}

impl UpdateReport {
    pub fn total_count(&self) -> usize {
        self.lumeos.len() + self.system.len() + self.flatpak.len() + self.firmware.len()
    }

    pub fn is_up_to_date(&self) -> bool {
        self.has_checked() && self.total_count() == 0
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
        let warnings = obj
            .get("warnings")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|w| w.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        Some(Self {
            checked_at: obj.get("checked_at").and_then(Value::as_str).unwrap_or("").to_string(),
            backend: obj.get("backend").and_then(Value::as_str).unwrap_or("unknown").to_string(),
            lumeos: parse_items("lumeos", UpdateCategory::LumeOS),
            system: parse_items("system", UpdateCategory::System),
            flatpak: parse_items("flatpak", UpdateCategory::Flatpak),
            firmware: parse_items("firmware", UpdateCategory::Firmware),
            reboot_required: obj.get("reboot_required").and_then(Value::as_bool).unwrap_or(false),
            snapper_available: obj.get("snapper_available").and_then(Value::as_bool).unwrap_or(false),
            warnings,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplyOptions {
    pub include_firmware: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyResult {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub log: String,
    pub snapshot_pre: Option<String>,
    pub snapshot_post: Option<String>,
    pub report: Option<UpdateReport>,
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
        // Skip header line if flatpak was invoked without --columns suppression.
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

/// Extracts `LUME_SNAPSHOT_PRE=<id>` and `LUME_SNAPSHOT_POST=<id>` markers
/// emitted by `lume-update-helper`.
pub fn parse_snapshot_markers(log: &str) -> (Option<String>, Option<String>) {
    let mut pre = None;
    let mut post = None;
    for line in log.lines() {
        let trimmed = line.trim();
        if let Some(v) = trimmed.strip_prefix("LUME_SNAPSHOT_PRE=") {
            let v = v.trim();
            if !v.is_empty() {
                pre = Some(v.to_string());
            }
        } else if let Some(v) = trimmed.strip_prefix("LUME_SNAPSHOT_POST=") {
            let v = v.trim();
            if !v.is_empty() {
                post = Some(v.to_string());
            }
        }
    }
    (pre, post)
}

/// Detects whether a reboot is required:
/// - Debian/Ubuntu: `/var/run/reboot-required` exists.
/// - Arch/CachyOS: running kernel release (`uname -r` / `/proc/sys/kernel/osrelease`)
///   no longer has a matching directory in `/usr/lib/modules` while at least one
///   installed kernel modules directory is present.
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
    // Only flag mismatch when another kernel modules directory is installed.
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

/// Pure helper for Snapper availability detection.
pub fn detect_snapper_in(configs_dir: &Path, has_bin: bool) -> bool {
    if !has_bin || !configs_dir.is_dir() {
        return false;
    }
    if configs_dir.join("root").is_file() {
        return true;
    }
    std::fs::read_dir(configs_dir)
        .ok()
        .map(|rd| rd.flatten().any(|e| e.path().is_file()))
        .unwrap_or(false)
}

pub fn detect_snapper_available() -> bool {
    detect_snapper_in(Path::new("/etc/snapper/configs"), command_exists("snapper"))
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

    // Howard Hinnant's civil_from_days algorithm.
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

    // Howard Hinnant's days_from_civil algorithm.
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

/// Human-friendly relative description of `checked_at` ("Just now", "5 min ago",
/// "2 hours ago", or formatted UTC date/time).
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
    std::env::split_paths(&path_var).any(|dir| is_executable(&dir.join(bin)))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

/// Picks the first existing executable helper path from `candidates`.
pub fn resolve_helper_from(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| is_executable(p)).cloned()
}

/// Resolves `lume-update-helper` in standard install locations and `script_path`.
pub fn resolve_helper_path() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(explicit) = std::env::var("LUMEOS_UPDATE_HELPER")
        && !explicit.is_empty()
    {
        candidates.push(PathBuf::from(explicit));
    }
    candidates.push(PathBuf::from("/usr/local/bin/lume-update-helper"));
    candidates.push(PathBuf::from("/usr/bin/lume-update-helper"));
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        candidates.push(PathBuf::from(home).join(".local/bin/lume-update-helper"));
    }
    candidates.push(crate::shell_ipc::script_path("lume-update-helper"));
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("scripts/lume-update-helper"));
    }
    resolve_helper_from(&candidates)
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

/// Runs a read-only check for available updates across system packages,
/// Flatpak applications, and firmware, then updates the on-disk cache.
///
/// NEVER runs `pacman -Sy` or modifies system state.
pub fn check_updates() -> UpdateReport {
    let backend = detect_backend().to_string();
    let mut warnings = Vec::new();
    let mut lumeos = Vec::new();
    let mut system = Vec::new();

    if backend == "pacman" {
        if command_exists("checkupdates") {
            match Command::new("checkupdates").stdin(Stdio::null()).output() {
                Ok(out) => {
                    let code = out.status.code().unwrap_or(-1);
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    // checkupdates exits 0 when updates are available and 2 when up to date.
                    if code == 0 {
                        let (l, s) = parse_checkupdates(&stdout);
                        lumeos = l;
                        system = s;
                    } else if code != 2 {
                        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        warnings.push(if err.is_empty() {
                            format!("checkupdates exited with status {code}.")
                        } else {
                            format!("checkupdates failed: {err}")
                        });
                    }
                }
                Err(e) => warnings.push(format!("Failed to run checkupdates: {e}")),
            }
        } else {
            warnings.push(
                "pacman-contrib (checkupdates) is not installed; system package updates could not be checked safely."
                    .to_string(),
            );
        }
    }

    let mut flatpak = Vec::new();
    if command_exists("flatpak") {
        match Command::new("flatpak")
            .args(["remote-ls", "--updates", "--columns=application,version,branch"])
            .stdin(Stdio::null())
            .output()
        {
            Ok(out) if out.status.success() => {
                flatpak = parse_flatpak_updates(&String::from_utf8_lossy(&out.stdout));
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                if !err.is_empty() && !err.contains("No remote refs found") {
                    warnings.push(format!("Flatpak update check failed: {err}"));
                }
            }
            Err(e) => warnings.push(format!("Failed to run flatpak: {e}")),
        }
    }

    let mut firmware = Vec::new();
    if command_exists("fwupdmgr") {
        match Command::new("fwupdmgr")
            .args(["get-updates", "--json"])
            .stdin(Stdio::null())
            .output()
        {
            Ok(out) => {
                let code = out.status.code().unwrap_or(-1);
                // fwupdmgr exits 0 with updates, 2 when no updates are available.
                if code == 0 {
                    firmware = parse_fwupdmgr_json(&String::from_utf8_lossy(&out.stdout));
                } else if code != 2 {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    if !err.is_empty() && !err.to_ascii_lowercase().contains("no updates") {
                        warnings.push(format!("Firmware check note: {err}"));
                    }
                }
            }
            Err(e) => warnings.push(format!("Failed to run fwupdmgr: {e}")),
        }
    }

    let report = UpdateReport {
        checked_at: format_utc_timestamp(now_unix_secs()),
        backend,
        lumeos,
        system,
        flatpak,
        firmware,
        reboot_required: detect_reboot_required(),
        snapper_available: detect_snapper_available(),
        warnings,
    };
    if let Err(e) = save_cached_report(&report) {
        log::warn!("failed to write update cache: {e}");
    }
    report
}

/// Applies available updates by invoking `lume-update-helper --apply` via
/// Polkit (`pkexec`), returning the combined log, any Snapper snapshot IDs,
/// and a refreshed `UpdateReport` when successful.
pub fn apply_updates(opts: ApplyOptions) -> ApplyResult {
    let Some(helper) = resolve_helper_path() else {
        return ApplyResult {
            success: false,
            exit_code: None,
            log: "Update helper script (lume-update-helper) was not found in /usr/local/bin, /usr/bin, or LumeOS scripts directory."
                .to_string(),
            snapshot_pre: None,
            snapshot_post: None,
            report: None,
        };
    };

    let mut helper_args = vec!["--apply".to_string()];
    if opts.include_firmware {
        helper_args.push("--include-firmware".to_string());
    }
    if opts.dry_run {
        helper_args.push("--dry-run".to_string());
    }

    let is_root = unsafe { libc::geteuid() } == 0;
    let mut cmd = if opts.dry_run || is_root {
        let mut c = Command::new(&helper);
        c.args(&helper_args);
        c
    } else {
        let mut c = Command::new("pkexec");
        c.arg(&helper);
        c.args(&helper_args);
        c
    };

    match cmd.stdin(Stdio::null()).output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let mut combined = String::new();
            if !stdout.is_empty() {
                combined.push_str(&stdout);
            }
            if !stderr.is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&stderr);
            }
            let (snapshot_pre, snapshot_post) = parse_snapshot_markers(&combined);
            let success = out.status.success();
            let report = if success && !opts.dry_run {
                Some(check_updates())
            } else {
                None
            };
            ApplyResult {
                success,
                exit_code: out.status.code(),
                log: combined.trim().to_string(),
                snapshot_pre,
                snapshot_post,
                report,
            }
        }
        Err(e) => ApplyResult {
            success: false,
            exit_code: None,
            log: format!("Failed to launch update helper: {e}"),
            snapshot_pre: None,
            snapshot_post: None,
            report: None,
        },
    }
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

        // Matching running kernel -> no reboot required.
        assert!(!detect_reboot_required_with(Some("6.13.1-cachyos"), &mods, &deb));

        // Running kernel removed after upgrade -> reboot required.
        assert!(detect_reboot_required_with(Some("6.12.9-cachyos"), &mods, &deb));

        // Debian flag present -> reboot required even if kernel matches.
        std::fs::write(&deb, "*** System restart required ***\n").unwrap();
        assert!(detect_reboot_required_with(Some("6.13.1-cachyos"), &mods, &deb));

        // Empty modules dir (e.g. container) -> no false positive.
        let empty_mods = d.join("empty-mods");
        std::fs::create_dir_all(&empty_mods).unwrap();
        let no_deb = d.join("no-flag");
        assert!(!detect_reboot_required_with(Some("6.13.1-cachyos"), &empty_mods, &no_deb));

        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn detects_snapper_configs() {
        let d = tmpdir("snapper");
        assert!(!detect_snapper_in(&d, false));
        assert!(!detect_snapper_in(&d, true));
        std::fs::write(d.join("root"), "SUBVOLUME=\"/\"\n").unwrap();
        assert!(detect_snapper_in(&d, true));
        assert!(!detect_snapper_in(&d, false));
        let _ = std::fs::remove_dir_all(&d);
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
    fn parses_snapshot_markers() {
        let log = "Creating pre snapshot...\nLUME_SNAPSHOT_PRE=42\nUpdating packages...\nLUME_SNAPSHOT_POST=43\nDone.\n";
        assert_eq!(parse_snapshot_markers(log), (Some("42".into()), Some("43".into())));
        assert_eq!(parse_snapshot_markers("no markers"), (None, None));
    }

    #[test]
    fn resolves_first_executable_helper() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmpdir("helper");
        let missing = d.join("missing");
        let non_exec = d.join("non_exec");
        let exec = d.join("lume-update-helper");
        std::fs::write(&non_exec, "#!/bin/sh\n").unwrap();
        std::fs::write(&exec, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exec, std::fs::Permissions::from_mode(0o755)).unwrap();

        let found = resolve_helper_from(&[missing, non_exec, exec.clone()]);
        assert_eq!(found, Some(exec));
        let _ = std::fs::remove_dir_all(&d);
    }
}
