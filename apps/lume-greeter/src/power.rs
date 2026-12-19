// SPDX-License-Identifier: GPL-3.0-only
//! System power actions via `org.freedesktop.login1` (`zbus`) and lightweight sysfs telemetry.

use std::fs;
use std::path::Path;

/// System power operations exposed at the bottom of the greeter / lock screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Sleep,
    Restart,
    ShutDown,
}

impl PowerAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sleep => "Sleep",
            Self::Restart => "Restart",
            Self::ShutDown => "Shut Down",
        }
    }

    pub fn login1_method(self) -> &'static str {
        match self {
            Self::Sleep => "Suspend",
            Self::Restart => "Reboot",
            Self::ShutDown => "PowerOff",
        }
    }
}

/// Invokes `org.freedesktop.login1.Manager.{Suspend,Reboot,PowerOff}(true)` on the system bus.
pub async fn execute_power_action(action: PowerAction) -> Result<(), String> {
    let conn = zbus::Connection::system()
        .await
        .map_err(|e| format!("Failed to connect to system D-Bus: {e}"))?;

    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await
    .map_err(|e| format!("Failed to bind login1 manager proxy: {e}"))?;

    proxy
        .call_method(action.login1_method(), &(true,))
        .await
        .map_err(|e| format!("Failed to trigger {}: {e}", action.label()))?;

    Ok(())
}

/// Battery telemetry read from `/sys/class/power_supply/BAT*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryStatus {
    pub percent: u8,
    pub charging: bool,
}

/// Lightweight system status shown in the top-right translucent status strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemStatus {
    pub hostname: String,
    pub battery: Option<BatteryStatus>,
    pub network_online: bool,
    pub network_wireless: bool,
}

impl SystemStatus {
    pub fn read() -> Self {
        let (network_online, network_wireless) = read_network_in(Path::new("/sys/class/net"));
        Self {
            hostname: read_hostname(),
            battery: read_battery_in(Path::new("/sys/class/power_supply")),
            network_online,
            network_wireless,
        }
    }
}

/// Reads the system hostname cleanly without spawning subprocesses.
pub fn read_hostname() -> String {
    if let Ok(raw) = fs::read_to_string("/etc/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if rc == 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        if let Ok(name) = std::str::from_utf8(&buf[..end])
            && !name.trim().is_empty()
        {
            return name.trim().to_string();
        }
    }
    "LumeOS".to_string()
}

/// Reads aggregate battery percentage and charging state from a sysfs power_supply directory.
pub fn read_battery_in(power_supply_dir: &Path) -> Option<BatteryStatus> {
    let entries = fs::read_dir(power_supply_dir).ok()?;
    let mut total_percent: u32 = 0;
    let mut count: u32 = 0;
    let mut charging = false;

    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with("BAT") {
            continue;
        }
        let Ok(cap_raw) = fs::read_to_string(path.join("capacity")) else {
            continue;
        };
        let Ok(cap) = cap_raw.trim().parse::<u8>() else {
            continue;
        };
        total_percent += u32::from(cap.min(100));
        count += 1;

        if let Ok(status_raw) = fs::read_to_string(path.join("status")) {
            let st = status_raw.trim();
            if st.eq_ignore_ascii_case("Charging") || st.eq_ignore_ascii_case("Full") {
                charging = true;
            }
        }
    }

    if count == 0 {
        None
    } else {
        Some(BatteryStatus {
            percent: (total_percent / count).min(100) as u8,
            charging,
        })
    }
}

/// Reads basic online / Wi-Fi state from `/sys/class/net`.
pub fn read_network_in(net_dir: &Path) -> (bool, bool) {
    let Ok(entries) = fs::read_dir(net_dir) else {
        return (false, false);
    };
    let mut online = false;
    let mut wireless = false;

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == "lo" || name_str.starts_with("docker") || name_str.starts_with("veth") {
            continue;
        }
        let path = entry.path();
        let Ok(state) = fs::read_to_string(path.join("operstate")) else {
            continue;
        };
        if state.trim().eq_ignore_ascii_case("up") {
            online = true;
            if path.join("wireless").exists() || name_str.starts_with("wl") {
                wireless = true;
            }
        }
    }
    (online, wireless)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_action_login1_methods_match_spec() {
        assert_eq!(PowerAction::Sleep.login1_method(), "Suspend");
        assert_eq!(PowerAction::Restart.login1_method(), "Reboot");
        assert_eq!(PowerAction::ShutDown.login1_method(), "PowerOff");
    }

    #[test]
    fn reads_battery_from_sysfs_dir() {
        let root = std::env::temp_dir().join(format!("lume-greeter-bat-{}", std::process::id()));
        let bat0 = root.join("BAT0");
        let ac = root.join("AC");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&bat0).unwrap();
        fs::create_dir_all(&ac).unwrap();
        fs::write(bat0.join("capacity"), "84\n").unwrap();
        fs::write(bat0.join("status"), "Charging\n").unwrap();
        fs::write(ac.join("online"), "1\n").unwrap();

        let status = read_battery_in(&root).expect("should detect BAT0");
        assert_eq!(
            status,
            BatteryStatus {
                percent: 84,
                charging: true
            }
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_network_state_from_sysfs_dir() {
        let root = std::env::temp_dir().join(format!("lume-greeter-net-{}", std::process::id()));
        let lo = root.join("lo");
        let wlan0 = root.join("wlan0");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&lo).unwrap();
        fs::create_dir_all(wlan0.join("wireless")).unwrap();
        fs::write(lo.join("operstate"), "unknown\n").unwrap();
        fs::write(wlan0.join("operstate"), "up\n").unwrap();

        assert_eq!(read_network_in(&root), (true, true));
        let _ = fs::remove_dir_all(&root);
    }
}
