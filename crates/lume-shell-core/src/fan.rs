//! ThinkPad fan level (thinkpad_acpi) and amdgpu clock preference
//! (Fan.qml, GpuPerf.qml).
//!
//! No service loop or background task: the fan island polls [`read_fan`] and
//! [`read_gpu`] only while open (zero-fork file reads), and writes go through
//! `sudo -n` to the root-owned helpers installed by `fan-level.sh --install`
//! and `gpu-perf.sh --install`.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::OnceLock;

use tokio::process::Command;

const FAN_PROC_PATH: &str = "/proc/acpi/ibm/fan";
const GPU_PREF_PATH: &str = "/var/lib/lume-gpu-perf/pref";
const FAN_HELPER: &str = "/usr/local/bin/lume-fan-level";
const GPU_HELPER: &str = "/usr/local/bin/lume-gpu-perf";
const FAN_INSTALL_HINT: &str = "run once: sudo bash scripts/fan-level.sh --install";
const GPU_INSTALL_HINT: &str = "run once: sudo bash scripts/gpu-perf.sh --install";

static K10TEMP_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
static AMDGPU_SCLK_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
static MAINS_ONLINE_PATHS: OnceLock<Vec<PathBuf>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FanInfo {
    /// Whether `/proc/acpi/ibm/fan` exposes a fan level (`thinkpad_acpi`).
    pub available: bool,
    /// `"auto" | "0".."7" | "full-speed"` (`"disengaged"` is normalized to `"full-speed"`).
    pub level: String,
    pub rpm: u32,
    /// CPU Tctl in °C (`0` if unavailable).
    pub temp_c: u32,
}

impl Default for FanInfo {
    fn default() -> Self {
        Self { available: false, level: "auto".into(), rpm: 0, temp_c: 0 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuInfo {
    /// Whether an `amdgpu` DRM card is present.
    pub available: bool,
    /// User preference (`"high"` | `"auto"`).
    pub pref: String,
    /// Active shader clock in MHz (`0` if unavailable).
    pub mhz: u32,
    pub on_ac: bool,
}

impl Default for GpuInfo {
    fn default() -> Self {
        Self { available: false, pref: "auto".into(), mhz: 0, on_ac: true }
    }
}

/// Reads ThinkPad fan state and CPU temperature directly without forking.
pub fn read_fan() -> FanInfo {
    let mut info = std::fs::read_to_string(FAN_PROC_PATH)
        .map(|text| parse_fan_proc(&text))
        .unwrap_or_default();
    info.temp_c = read_k10temp();
    info
}

/// Reads amdgpu clock preference, current shader clock, and AC state directly without forking.
pub fn read_gpu() -> GpuInfo {
    let Some(sclk_path) = AMDGPU_SCLK_PATH.get_or_init(resolve_amdgpu_sclk) else {
        return GpuInfo::default();
    };
    let pref = match std::fs::read_to_string(GPU_PREF_PATH) {
        Ok(s) if s.trim() == "high" => "high".into(),
        _ => "auto".into(),
    };
    let mhz = std::fs::read_to_string(sclk_path).map(|t| parse_sclk_mhz(&t)).unwrap_or(0);
    let mains = MAINS_ONLINE_PATHS.get_or_init(resolve_mains_online);
    let on_ac = if mains.is_empty() {
        true
    } else {
        mains.iter().any(|p| std::fs::read_to_string(p).is_ok_and(|t| t.trim() == "1"))
    };
    GpuInfo { available: true, pref, mhz, on_ac }
}

/// Sets the ThinkPad fan level via the root-owned helper (`sudo -n`).
///
/// Only `"auto"`, `"4"`..=`"7"`, and `"full-speed"` are accepted so the fan
/// cannot be pinned dangerously low.
pub async fn set_fan(level: &str) -> Result<(), String> {
    if !matches!(level, "auto" | "4" | "5" | "6" | "7" | "full-speed") {
        return Err(format!("invalid fan level: {level}"));
    }
    run_helper(&["-n", FAN_HELPER, level], FAN_INSTALL_HINT, "could not set the fan level").await
}

/// Sets the amdgpu clock preference (`"high"` | `"auto"`) via the root-owned helper (`sudo -n`).
pub async fn set_gpu(mode: &str) -> Result<(), String> {
    if !matches!(mode, "high" | "auto") {
        return Err(format!("invalid GPU mode: {mode}"));
    }
    run_helper(&["-n", GPU_HELPER, "set", mode], GPU_INSTALL_HINT, "could not set the GPU clock").await
}

async fn run_helper(args: &[&str], install_hint: &str, fallback: &str) -> Result<(), String> {
    let output = Command::new("sudo")
        .args(args)
        .output()
        .await
        .map_err(|e| map_helper_error(&e.to_string(), install_hint, fallback))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(map_helper_error(&stderr, install_hint, fallback))
}

fn map_helper_error(stderr: &str, install_hint: &str, fallback: &str) -> String {
    let msg = stderr.trim();
    if msg.is_empty() {
        return fallback.into();
    }
    if msg.contains("password is required")
        || msg.contains("not allowed")
        || msg.contains("command not found")
        || msg.contains("No such file")
    {
        return install_hint.into();
    }
    msg.lines().last().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(fallback).into()
}

fn parse_fan_proc(text: &str) -> FanInfo {
    let mut level: Option<String> = None;
    let mut rpm: u32 = 0;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("level:")
            && let Some(val) = rest.split_whitespace().next()
        {
            // thinkpad_acpi reports full-speed as "disengaged" (aliases of the same EC mode).
            level = Some(if val == "disengaged" { "full-speed".into() } else { val.into() });
        } else if let Some(rest) = line.strip_prefix("speed:")
            && let Some(val) = rest.split_whitespace().next()
        {
            rpm = val.parse().unwrap_or(0);
        }
    }
    match level {
        Some(level) => FanInfo { available: true, level, rpm, temp_c: 0 },
        None => FanInfo { available: false, level: "auto".into(), rpm, temp_c: 0 },
    }
}

fn parse_sclk_mhz(text: &str) -> u32 {
    for line in text.lines() {
        if let Some((before, _)) = line.split_once("Mhz *") {
            let start = before.rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1);
            if let Ok(mhz) = before[start..].parse::<u32>() {
                return mhz;
            }
        }
    }
    0
}

fn resolve_k10temp() -> Option<PathBuf> {
    let entries = std::fs::read_dir("/sys/class/hwmon").ok()?;
    for entry in entries.flatten() {
        let dir = entry.path();
        if std::fs::read_to_string(dir.join("name")).is_ok_and(|n| n.trim() == "k10temp") {
            return Some(dir.join("temp1_input"));
        }
    }
    None
}

fn read_k10temp() -> u32 {
    let Some(path) = K10TEMP_PATH.get_or_init(resolve_k10temp) else {
        return 0;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return 0;
    };
    let Ok(milli) = text.trim().parse::<f64>() else {
        return 0;
    };
    (milli / 1000.0).round().max(0.0) as u32
}

fn resolve_amdgpu_sclk() -> Option<PathBuf> {
    for n in 0..10 {
        let device = PathBuf::from(format!("/sys/class/drm/card{n}/device"));
        if let Ok(driver) = std::fs::canonicalize(device.join("driver"))
            && driver.file_name() == Some(OsStr::new("amdgpu"))
        {
            return Some(device.join("pp_dpm_sclk"));
        }
    }
    None
}

fn resolve_mains_online() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if std::fs::read_to_string(dir.join("type")).is_ok_and(|t| t.trim() == "Mains") {
            paths.push(dir.join("online"));
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fan_proc_and_normalizes_disengaged() {
        let normal = "status:\t\tenabled\nspeed:\t\t3450\nlevel:\t\t7\n";
        assert_eq!(
            parse_fan_proc(normal),
            FanInfo { available: true, level: "7".into(), rpm: 3450, temp_c: 0 }
        );

        let full = "status:\t\tenabled\nspeed:\t\t5200\nlevel:\t\tdisengaged\n";
        assert_eq!(
            parse_fan_proc(full),
            FanInfo { available: true, level: "full-speed".into(), rpm: 5200, temp_c: 0 }
        );
    }

    #[test]
    fn parses_active_sclk_line() {
        let sample = "0: 600Mhz\n1: 1450Mhz *\n2: 2200Mhz\n";
        assert_eq!(parse_sclk_mhz(sample), 1450);
        assert_eq!(parse_sclk_mhz("0: 600Mhz\n"), 0);
    }

    #[test]
    fn maps_sudo_and_helper_errors() {
        assert_eq!(
            map_helper_error("sudo: a password is required\n", FAN_INSTALL_HINT, "fallback"),
            FAN_INSTALL_HINT
        );
        assert_eq!(
            map_helper_error(
                "sudo: /usr/local/bin/lume-gpu-perf: command not found",
                GPU_INSTALL_HINT,
                "fallback"
            ),
            GPU_INSTALL_HINT
        );
        assert_eq!(
            map_helper_error("line one\npermission denied\n", FAN_INSTALL_HINT, "fallback"),
            "permission denied"
        );
        assert_eq!(map_helper_error("   ", FAN_INSTALL_HINT, "fallback"), "fallback");
    }
}
