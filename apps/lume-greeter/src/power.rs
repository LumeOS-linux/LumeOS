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

    let Err(err) = proxy.call_method(action.login1_method(), &(true,)).await else {
        return Ok(());
    };
    let err = format!("Failed to trigger {}: {err}", action.label());
    if !err.contains("nhibit") {
        return Err(err);
    }
    // logind may not say who is in the way; without an answer soon, its own words.
    let held = tokio::time::timeout(std::time::Duration::from_secs(1), proxy.call("ListInhibitors", &())).await;
    let held: Vec<Inhibitor> = held.ok().and_then(Result::ok).unwrap_or_default();
    Err(held_up_by(action, &held).unwrap_or(err))
}

/// What, who, why, mode, user and process.
type Inhibitor = (String, String, String, String, u32, u32);

/// Who does not let `action` happen, of what logind lists. The names are the
/// programs' own: a short line of plain text here, whatever they hold.
fn held_up_by(action: PowerAction, held: &[Inhibitor]) -> Option<String> {
    const LONGEST: usize = 40;
    let what = if action == PowerAction::Sleep { "sleep" } else { "shutdown" };
    let mut names: Vec<String> = Vec::new();
    for (whats, who, _, mode, ..) in held {
        if !mode.starts_with("block") || !whats.split(':').any(|w| w == what) {
            continue;
        }
        // No control nor direction marks, which would write over the rest.
        let plain = |c: &char| !c.is_control() && !matches!(c, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}');
        let clean: String = who.chars().filter(plain).collect();
        let clean = clean.trim();
        let mut name: String = clean.chars().take(LONGEST).collect();
        if clean.chars().count() > LONGEST {
            name.push('…');
        }
        if name.is_empty() {
            name = "A program without a name".to_string();
        }
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let first = names.first()?;
    let who = match names.len() - 1 {
        0 => format!("{first} is"),
        n => format!("{first} and {n} more are"),
    };
    let held = match action {
        PowerAction::Sleep => "sleep",
        PowerAction::Restart => "a restart",
        PowerAction::ShutDown => "a shutdown",
    };
    Some(format!("{who} preventing {held} right now"))
}

/// Who has a desktop or a text login open: the full name is the caller's to
/// find. The login screen's own session, and what the system keeps of somebody
/// who is gone, are nobody's.
pub async fn signed_in() -> Result<Vec<String>, String> {
    const LOGIN1: &str = "org.freedesktop.login1";
    type Session = (String, u32, String, String, zbus::zvariant::OwnedObjectPath);
    let all = async {
        let conn = zbus::Connection::system().await?;
        let manager = zbus::Proxy::new(&conn, LOGIN1, "/org/freedesktop/login1", "org.freedesktop.login1.Manager").await?;
        let sessions: Vec<Session> = manager.call("ListSessions", &()).await?;
        let mut found = Vec::new();
        for (_, _, user, _, path) in sessions {
            let session = zbus::Proxy::new(&conn, LOGIN1, path, "org.freedesktop.login1.Session").await?;
            // What cannot be read counts as somebody: it only asks once more.
            let class = session.get_property::<String>("Class").await.unwrap_or_else(|_| "user".to_string());
            let state = session.get_property::<String>("State").await.unwrap_or_default();
            found.push((user, class, state));
        }
        Ok::<_, zbus::Error>(people(found))
    };
    match tokio::time::timeout(std::time::Duration::from_secs(2), all).await {
        Ok(found) => found.map_err(|e| e.to_string()),
        Err(_) => Err("logind did not answer".to_string()),
    }
}

/// Of the sessions (user, class, state), whose are open: each of them once.
fn people(sessions: Vec<(String, String, String)>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (user, class, state) in sessions {
        // "user", and those logind adds to it: "user-early", "user-light"…
        let is_person = class == "user" || class.starts_with("user-");
        if is_person && state != "closing" && !out.contains(&user) {
            out.push(user);
        }
    }
    out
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
    fn who_is_in_the_way_is_said_in_a_short_line() {
        let held = |what: &str, who: &str, mode: &str| (what.to_string(), who.to_string(), "why".to_string(), mode.to_string(), 0, 1);
        let say = |action, held: &[Inhibitor]| held_up_by(action, held);
        let updating = held("shutdown:sleep", "Package manager", "block");
        assert_eq!(say(PowerAction::ShutDown, &[updating.clone()]).unwrap(), "Package manager is preventing a shutdown right now");
        assert_eq!(say(PowerAction::Sleep, &[updating.clone()]).unwrap(), "Package manager is preventing sleep right now");
        let two = [updating.clone(), updating, held("shutdown", "backup", "block")];
        assert_eq!(say(PowerAction::Restart, &two).unwrap(), "Package manager and 1 more are preventing a restart right now");
        // Those that only delay it, or hold something else, are not in the way.
        let others = [held("sleep:shutdown", "NetworkManager", "delay"), held("handle-lid-switch", "desktop", "block")];
        assert_eq!(say(PowerAction::ShutDown, &others), None);
        assert_eq!(say(PowerAction::ShutDown, &[]), None);
        // What a program calls itself is its own affair.
        let odd = say(PowerAction::ShutDown, &[held("shutdown", &format!("a\n\u{202E}{}", "b".repeat(5000)), "block")]).unwrap();
        assert!(odd.starts_with("abbb") && odd.chars().count() < 80 && !odd.contains(['\n', '\u{202E}']), "{odd}");
        assert!(say(PowerAction::ShutDown, &[held("shutdown", "\u{200B} ", "block")]).unwrap().starts_with("A program without a name"));
    }

    #[test]
    fn who_is_signed_in_is_neither_the_login_screen_nor_who_left() {
        let s = |user: &str, class: &str, state: &str| (user.to_string(), class.to_string(), state.to_string());
        assert!(people(vec![]).is_empty());
        assert!(people(vec![s("greeter", "greeter", "active"), s("greeter", "manager", "active")]).is_empty());
        assert!(people(vec![s("ana", "user", "closing"), s("ana", "manager", "active")]).is_empty());
        let open = vec![s("greeter", "greeter", "active"), s("ana", "user", "online"), s("rui", "user-early", "active"), s("ana", "user", "active"), s("eva", "user", "")];
        assert_eq!(people(open), ["ana", "rui", "eva"]);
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
