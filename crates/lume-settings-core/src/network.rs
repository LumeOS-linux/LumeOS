//! Settings → Network (NetworkPage.qml): wired devices and VPN connections
//! from nmcli, the GNOME proxy settings from gsettings, and a VPN import
//! through the file portal (scripts/pick-path.py) and nmcli.

use std::process::{Command, Stdio};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Wired {
    pub device: String,
    pub state: String,
    pub connection: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Vpn {
    pub name: String,
    pub kind: String,
    pub connected: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Proxy {
    /// "none", "manual" or "auto".
    pub mode: String,
    pub http_host: String,
    pub http_port: i64,
    pub https_host: String,
    pub https_port: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub wired: Vec<Wired>,
    pub vpn: Vec<Vpn>,
    pub proxy: Proxy,
}

pub const PROXY_MODES: [&str; 3] = ["none", "manual", "auto"];
pub const PROXY_LABELS: [&str; 3] = ["None", "Manual", "Automatic"];

/// The fields of one `nmcli -t` line: split on ':' not escaped as '\:'.
pub fn terse_fields(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(n) = chars.next() {
                    out.last_mut().unwrap().push(n);
                }
            }
            ':' => out.push(String::new()),
            _ => out.last_mut().unwrap().push(c),
        }
    }
    out
}

/// `nmcli -t -f DEVICE,TYPE,STATE,CONNECTION device status`, ethernet only.
pub fn parse_wired(raw: &str) -> Vec<Wired> {
    raw.lines()
        .map(terse_fields)
        .filter(|f| f.len() >= 3 && f[1] == "ethernet")
        .map(|f| Wired { device: f[0].clone(), state: f[2].clone(), connection: f.get(3).cloned().unwrap_or_default() })
        .collect()
}

/// `nmcli -t -f NAME,TYPE,DEVICE connection show`, vpn and wireguard only.
pub fn parse_vpn(raw: &str) -> Vec<Vpn> {
    raw.lines()
        .map(terse_fields)
        .filter(|f| f.len() >= 2 && (f[1] == "vpn" || f[1] == "wireguard"))
        .map(|f| Vpn { name: f[0].clone(), kind: f[1].clone(), connected: f.get(2).is_some_and(|d| !d.is_empty()) })
        .collect()
}

/// A gsettings value without its quotes ('x' → x).
pub fn strip_quotes(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') { s[1..s.len() - 1].to_string() } else { s.to_string() }
}

fn output(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn gsettings(schema: &str, key: &str) -> String {
    strip_quotes(&output("gsettings", &["get", schema, key]))
}

/// Proxy port: `gsettings get` prints "0" or "uint32 0" style values.
fn port(s: &str) -> i64 {
    s.split_whitespace().last().and_then(|p| p.parse().ok()).unwrap_or(0)
}

pub fn read() -> Status {
    Status {
        wired: parse_wired(&output("nmcli", &["-t", "-f", "DEVICE,TYPE,STATE,CONNECTION", "device", "status"])),
        vpn: parse_vpn(&output("nmcli", &["-t", "-f", "NAME,TYPE,DEVICE", "connection", "show"])),
        proxy: Proxy {
            mode: gsettings("org.gnome.system.proxy", "mode"),
            http_host: gsettings("org.gnome.system.proxy.http", "host"),
            http_port: port(&gsettings("org.gnome.system.proxy.http", "port")),
            https_host: gsettings("org.gnome.system.proxy.https", "host"),
            https_port: port(&gsettings("org.gnome.system.proxy.https", "port")),
        },
    }
}

pub fn state_label(state: &str) -> String {
    match state {
        "connected" => "Connected".into(),
        "disconnected" => "Disconnected".into(),
        "unavailable" => "Cable unplugged".into(),
        "unmanaged" => "Unmanaged".into(),
        "" => "Unknown".into(),
        s => capitalize(s),
    }
}

pub fn type_label(kind: &str) -> String {
    match kind {
        "vpn" => "VPN".into(),
        "wireguard" => "WireGuard".into(),
        "" => "VPN".into(),
        s => capitalize(s),
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn run(cmd: &str, args: &[&str]) {
    match Command::new(cmd).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).output() {
        Ok(o) if !o.status.success() => log::warn!("{cmd} {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim()),
        Err(e) => log::warn!("{cmd}: {e}"),
        _ => {}
    }
}

pub fn set_device(device: &str, connect: bool) {
    run("nmcli", &["device", if connect { "connect" } else { "disconnect" }, device]);
}

pub fn set_vpn(name: &str, up: bool) {
    run("nmcli", &["connection", if up { "up" } else { "down" }, name]);
}

pub fn set_proxy_mode(mode: &str) {
    if PROXY_MODES.contains(&mode) {
        run("gsettings", &["set", "org.gnome.system.proxy", "mode", mode]);
    }
}

/// nmcli's import type for a VPN config file.
pub fn import_type(path: &str) -> Option<&'static str> {
    let p = path.to_lowercase();
    if p.ends_with(".ovpn") {
        Some("openvpn")
    } else if p.ends_with(".conf") || p.ends_with(".toml") {
        Some("wireguard")
    } else {
        None
    }
}

/// Asks for a config through the file portal and imports it. (The QML
/// meant the same but called the picker without its path.)
pub fn import_vpn() {
    let picker = crate::shell_ipc::script_path("pick-path.py");
    let chosen = Command::new("python3")
        .arg("-I")
        .arg(&picker)
        .args(["--title", "Import VPN", "--filter", "VPN configs", "*.ovpn;*.conf;*.toml"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let Some(file) = chosen.lines().next().filter(|f| !f.is_empty()) else { return };
    if let Some(kind) = import_type(file) {
        run("nmcli", &["connection", "import", "type", kind, "file", file]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nmcli_terse() {
        let wired = parse_wired("enp1s0:ethernet:connected:Wired connection 1\nwlan0:wifi:connected:Casa\nlo:loopback:connected (externally):lo\n");
        assert_eq!(wired, vec![Wired { device: "enp1s0".into(), state: "connected".into(), connection: "Wired connection 1".into() }]);
        let vpn = parse_vpn("Casa:802-11-wireless:wlan0\nwork:vpn:\nwg0:wireguard:wg0\nodd\\:name:vpn:\n");
        assert_eq!(vpn.len(), 3);
        assert!(!vpn[0].connected && vpn[1].connected);
        assert_eq!(vpn[2].name, "odd:name");
        assert_eq!(terse_fields("a\\:b:c"), vec!["a:b", "c"]);
    }

    #[test]
    fn labels_and_values() {
        assert_eq!(state_label("unavailable"), "Cable unplugged");
        assert_eq!(state_label("connecting"), "Connecting");
        assert_eq!(type_label("wireguard"), "WireGuard");
        assert_eq!(strip_quotes("'manual'"), "manual");
        assert_eq!(port("uint32 8080"), 8080);
        assert_eq!(port("3128"), 3128);
        assert_eq!(import_type("/x/a.OVPN"), Some("openvpn"));
        assert_eq!(import_type("/x/wg0.conf"), Some("wireguard"));
        assert_eq!(import_type("/x/a.txt"), None);
    }
}
