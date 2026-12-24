//! Wi-Fi (WifiPage.qml): NetworkManager radio state, scan cache / forced
//! rescan, active connection details, saved profiles, connect, forget, and
//! reading a saved PSK through `nmcli`.
//!
//! Passwords are never logged or included in error messages.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    pub signal: u8,
    pub security: String,
    pub in_use: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedNetwork {
    pub name: String,
    pub autoconnect: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveConnection {
    pub ssid: String,
    pub ip: String,
    pub gateway: String,
    pub dns: String,
    pub security: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WifiSnapshot {
    pub radio_enabled: Option<bool>,
    /// `Some(list)` only when `nmcli device wifi list --rescan no` exited 0;
    /// `None` on failure so the UI keeps the previous list instead of blanking.
    pub available: Option<Vec<WifiNetwork>>,
    pub saved: Option<Vec<SavedNetwork>>,
    pub active: Option<ActiveConnection>,
}

/// Splits one line of `nmcli -t` output on unescaped `:` separators and
/// unescapes `\:` and `\\` within each field.
pub fn split_terse_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(next) => cur.push(next),
                None => cur.push('\\'),
            },
            ':' => {
                fields.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    fields.push(cur);
    fields
}

/// Parses `nmcli -t -f WIFI radio`.
pub fn parse_radio(raw: &str) -> bool {
    raw.trim() == "enabled"
}

/// Parses `nmcli -t -f IN-USE,SSID,SIGNAL,SECURITY device wifi list`.
///
/// Mirrors `WifiPage.qml`'s `_applyList`: drops hidden/empty SSIDs, merges
/// multi-AP duplicates preserving `in_use` and the strongest signal, and sorts
/// active first then by descending signal.
pub fn parse_wifi_list(raw: &str) -> Vec<WifiNetwork> {
    let mut by_ssid: HashMap<String, WifiNetwork> = HashMap::new();
    for line in raw.lines() {
        if line.is_empty() {
            continue;
        }
        let parts = split_terse_fields(line);
        if parts.len() < 4 {
            continue;
        }
        let ssid = parts[1].as_str();
        if ssid.is_empty() {
            continue;
        }
        let in_use = parts[0] == "*";
        let signal = parts[2].parse::<u8>().unwrap_or(0).min(100);
        let security = parts[3].clone();

        if let Some(prev) = by_ssid.get_mut(ssid) {
            prev.in_use = prev.in_use || in_use;
            if signal > prev.signal {
                prev.signal = signal;
            }
            if prev.security.is_empty() && !security.is_empty() {
                prev.security = security;
            }
        } else {
            by_ssid.insert(
                ssid.to_string(),
                WifiNetwork { ssid: ssid.to_string(), signal, security, in_use },
            );
        }
    }
    let mut nets: Vec<WifiNetwork> = by_ssid.into_values().collect();
    nets.sort_by(|a, b| {
        b.in_use
            .cmp(&a.in_use)
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    nets
}

/// Parses `nmcli -t -f NAME,TYPE,AUTOCONNECT connection show`.
pub fn parse_saved_connections(raw: &str) -> Vec<SavedNetwork> {
    let mut out = Vec::new();
    for line in raw.lines() {
        if line.is_empty() {
            continue;
        }
        let parts = split_terse_fields(line);
        if parts.len() < 3 {
            continue;
        }
        if parts[1] == "802-11-wireless" {
            out.push(SavedNetwork { name: parts[0].clone(), autoconnect: parts[2] == "yes" });
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Parses `nmcli -t -f NAME,TYPE,DEVICE connection show --active` and returns
/// `(connection_name, device)` for the first active Wi-Fi connection.
pub fn parse_active_wifi_entry(raw: &str) -> Option<(String, String)> {
    for line in raw.lines() {
        if line.is_empty() {
            continue;
        }
        let parts = split_terse_fields(line);
        if parts.len() >= 3 && parts[1] == "802-11-wireless" {
            return Some((parts[0].clone(), parts[2].clone()));
        }
    }
    None
}

/// Parses `nmcli -t -f IP4.ADDRESS,IP4.GATEWAY,IP4.DNS device show <dev>` into
/// `(first_ip, gateway, dns)`, the DNS servers joined with " | " as
/// `nmcli -g IP4.DNS` prints them (what the QML page shows).
pub fn parse_device_ip4(raw: &str) -> (String, String, String) {
    let mut ip = String::new();
    let mut gateway = String::new();
    let mut dns: Vec<String> = Vec::new();
    for line in raw.lines() {
        if line.is_empty() {
            continue;
        }
        let parts = split_terse_fields(line);
        if parts.len() < 2 {
            continue;
        }
        let key = parts[0].as_str();
        let val = parts[1..].join(":").trim().to_string();
        if val.is_empty() {
            continue;
        }
        if key == "IP4.ADDRESS" || key.starts_with("IP4.ADDRESS[") {
            if ip.is_empty() {
                ip = val;
            }
        } else if key == "IP4.GATEWAY" {
            if gateway.is_empty() {
                gateway = val;
            }
        } else if key == "IP4.DNS" || key.starts_with("IP4.DNS[") {
            dns.push(val);
        }
    }
    (ip, gateway, dns.join(" | "))
}

/// Strips trailing newlines from `nmcli -s -g 802-11-wireless-security.psk`
/// without trimming spaces (a Wi-Fi passphrase may start or end with spaces).
pub fn parse_psk(raw: &str) -> String {
    raw.trim_end_matches(['\r', '\n']).to_string()
}

/// Signal bar tier (1..=3), matching `WifiSignalIcon.qml`.
pub fn signal_bars(signal: u8) -> u8 {
    if signal > 66 {
        3
    } else if signal > 33 {
        2
    } else {
        1
    }
}

/// Security label shown in the active connection card (`"Open"` when empty).
pub fn display_security(security: &str) -> &str {
    if security.is_empty() { "Open" } else { security }
}

/// The name people know a saved connection's `key-mgmt` by, after
/// nm-settings(5); one that is not known here is shown as it came. An open
/// network has no `key-mgmt`: "none" is of one that has a key all the same.
pub fn security_name(key_mgmt: &str) -> &str {
    match key_mgmt {
        "" => "Open",
        "owe" => "Enhanced Open",
        "none" => "WEP",
        "wpa-psk" => "WPA2/WPA3 Personal",
        "sae" => "WPA3 Personal",
        "wpa-eap" => "Enterprise",
        "ieee8021x" => "Dynamic WEP",
        "wpa-eap-suite-b-192" => "WPA3 Enterprise",
        other => other,
    }
}

fn nmcli_stdout(args: &[&str]) -> Option<String> {
    let out = Command::new("nmcli").args(args).stdin(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn read_radio() -> Option<bool> {
    nmcli_stdout(&["-t", "-f", "WIFI", "radio"]).map(|s| parse_radio(&s))
}

/// Reads the Wi-Fi AP list. `rescan = false` passes `--rescan no` (cache-only,
/// ~30 ms); `rescan = true` passes `--rescan yes` (forces a real radio scan,
/// ~7 s, with a 20 s `-w` timeout matching the QML watchdog).
///
/// Returns `None` if `nmcli` exits non-zero so callers never blank the list on
/// transient failures.
pub fn list_networks(rescan: bool) -> Option<Vec<WifiNetwork>> {
    let args: &[&str] = if rescan {
        &["-w", "20", "-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "device", "wifi", "list", "--rescan", "yes"]
    } else {
        &["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "device", "wifi", "list", "--rescan", "no"]
    };
    nmcli_stdout(args).map(|s| parse_wifi_list(&s))
}

pub fn read_saved() -> Option<Vec<SavedNetwork>> {
    nmcli_stdout(&["-t", "-f", "NAME,TYPE,AUTOCONNECT", "connection", "show"]).map(|s| parse_saved_connections(&s))
}

pub fn read_active_connection() -> Option<ActiveConnection> {
    let active_raw = nmcli_stdout(&["-t", "-f", "NAME,TYPE,DEVICE", "connection", "show", "--active"])?;
    let Some((ssid, dev)) = parse_active_wifi_entry(&active_raw) else {
        return Some(ActiveConnection::default());
    };
    let (ip, gateway, dns) = nmcli_stdout(&["-t", "-f", "IP4.ADDRESS,IP4.GATEWAY,IP4.DNS", "device", "show", &dev])
        .map(|s| parse_device_ip4(&s))
        .unwrap_or_default();
    let security = nmcli_stdout(&["-t", "-g", "802-11-wireless-security.key-mgmt", "connection", "show", "id", &ssid])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    Some(ActiveConnection { ssid, ip, gateway, dns, security })
}

/// Cache-only snapshot of radio, AP list (`--rescan no`), saved profiles, and
/// active Wi-Fi details.
pub fn read_snapshot() -> WifiSnapshot {
    WifiSnapshot {
        radio_enabled: read_radio(),
        available: list_networks(false),
        saved: read_saved(),
        active: read_active_connection(),
    }
}

pub fn set_radio(enabled: bool) -> bool {
    let state = if enabled { "on" } else { "off" };
    Command::new("nmcli")
        .args(["radio", "wifi", state])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// An open network or a saved one. With a password it is [`crate::wifi_connect::connect`].
/// `nmcli` gives up after 90 s by itself, unless NetworkManager does not answer it.
pub fn connect(ssid: &str) -> bool {
    succeeds_within(Command::new("nmcli").args(["device", "wifi", "connect", ssid]), Duration::from_secs(120))
}

/// Runs `command` to its end, or for `patience` at most: one still running then is killed.
fn succeeds_within(command: &mut Command, patience: Duration) -> bool {
    let quiet = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let Ok(mut child) = quiet.spawn() else { return false };
    let deadline = Instant::now() + patience;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

pub fn forget(name: &str) -> bool {
    Command::new("nmcli")
        .args(["connection", "delete", "id", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn disconnect(name: &str) -> bool {
    Command::new("nmcli")
        .args(["connection", "down", "id", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Reads the saved PSK for `name` via `nmcli -s -g 802-11-wireless-security.psk`.
/// Returns an empty string for open networks. Never logs the secret.
pub fn read_saved_password(name: &str) -> Option<String> {
    let out = Command::new("nmcli")
        .args(["-s", "-g", "802-11-wireless-security.psk", "connection", "show", "id", name])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return Some(String::new());
    }
    Some(parse_psk(&String::from_utf8_lossy(&out.stdout)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_that_does_not_end_is_killed() {
        let started = Instant::now();
        assert!(!succeeds_within(Command::new("sleep").arg("60"), Duration::from_millis(300)));
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(succeeds_within(Command::new("sleep").arg("0"), Duration::from_secs(20)));
        assert!(!succeeds_within(&mut Command::new("false"), Duration::from_secs(20)));
    }

    #[test]
    fn splits_terse_fields_with_escapes() {
        assert_eq!(split_terse_fields("*:Home:87:WPA2"), vec!["*", "Home", "87", "WPA2"]);
        assert_eq!(
            split_terse_fields(r" :My\:WiFi\\5G:64:WPA2 WPA3"),
            vec![" ", r"My:WiFi\5G", "64", "WPA2 WPA3"]
        );
        assert_eq!(split_terse_fields(" :OpenNet:40:"), vec![" ", "OpenNet", "40", ""]);
    }

    #[test]
    fn parses_radio_state() {
        assert!(parse_radio("enabled\n"));
        assert!(!parse_radio("disabled\n"));
        assert!(!parse_radio(""));
    }

    #[test]
    fn parses_dedups_and_sorts_wifi_list() {
        let raw = "\
 :Office:52:WPA2
*:Home:71:WPA2
 :Office:88:WPA2
 :HiddenSkip:99:WPA2
 ::95:WPA2
 :Cafe\\:Guest:30:
 :Home:92:WPA2
badline
";
        let nets = parse_wifi_list(raw);
        assert_eq!(
            nets,
            vec![
                // Active network always first, with strongest signal merged from duplicates.
                WifiNetwork { ssid: "Home".into(), signal: 92, security: "WPA2".into(), in_use: true },
                WifiNetwork { ssid: "HiddenSkip".into(), signal: 99, security: "WPA2".into(), in_use: false },
                WifiNetwork { ssid: "Office".into(), signal: 88, security: "WPA2".into(), in_use: false },
                WifiNetwork { ssid: "Cafe:Guest".into(), signal: 30, security: "".into(), in_use: false },
            ]
        );
    }

    #[test]
    fn parses_and_sorts_saved_connections() {
        let raw = "\
Wired connection 1:802-3-ethernet:yes
zeta:802-11-wireless:no
Alpha:802-11-wireless:yes
tailscale0:tun:yes
beta\\:home:802-11-wireless:yes
";
        let saved = parse_saved_connections(raw);
        assert_eq!(
            saved,
            vec![
                SavedNetwork { name: "Alpha".into(), autoconnect: true },
                SavedNetwork { name: "beta:home".into(), autoconnect: true },
                SavedNetwork { name: "zeta".into(), autoconnect: false },
            ]
        );
    }

    #[test]
    fn parses_active_wifi_and_ip4_details() {
        let active = "\
Wired connection 1:802-3-ethernet:enp2s0
My\\:Home:802-11-wireless:wlan0
tailscale0:tun:tailscale0
";
        assert_eq!(parse_active_wifi_entry(active), Some(("My:Home".into(), "wlan0".into())));
        assert_eq!(parse_active_wifi_entry("Wired:802-3-ethernet:eth0\n"), None);

        let dev = "\
IP4.ADDRESS[1]:192.0.2.108/24
IP4.ADDRESS[2]:10.0.0.5/24
IP4.GATEWAY:192.0.2.1
IP4.DNS[1]:1.1.1.1
IP4.DNS[2]:8.8.8.8
";
        assert_eq!(
            parse_device_ip4(dev),
            ("192.0.2.108/24".into(), "192.0.2.1".into(), "1.1.1.1 | 8.8.8.8".into())
        );
    }

    #[test]
    fn parses_psk_preserving_spaces() {
        assert_eq!(parse_psk(" my secret \n\n"), " my secret ");
        assert_eq!(parse_psk("\n"), "");
    }

    #[test]
    fn maps_signal_bars_and_security_label() {
        assert_eq!(signal_bars(0), 1);
        assert_eq!(signal_bars(33), 1);
        assert_eq!(signal_bars(34), 2);
        assert_eq!(signal_bars(66), 2);
        assert_eq!(signal_bars(67), 3);
        assert_eq!(signal_bars(100), 3);
        assert_eq!(display_security(""), "Open");
        assert_eq!(display_security("wpa-psk"), "wpa-psk");
    }

    #[test]
    fn a_known_security_has_its_name() {
        let named = [("", "Open"), ("none", "WEP"), ("owe", "Enhanced Open"), ("wpa-psk", "WPA2/WPA3 Personal"), ("sae", "WPA3 Personal")];
        for (key_mgmt, name) in named.into_iter().chain([("ieee8021x", "Dynamic WEP"), ("wpa-eap", "Enterprise"), ("wpa-x", "wpa-x")]) {
            assert_eq!(security_name(key_mgmt), name);
        }
    }
}
