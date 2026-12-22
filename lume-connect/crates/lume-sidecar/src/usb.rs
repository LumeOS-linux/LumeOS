//! USB Sidecar (`adb reverse`) helper and host IP discovery (LAN + Tailscale), and what is told
//! to the paired devices so they find the host without typing an address (F49).

use std::process::Stdio;
use tokio::process::Command;
use tracing::{debug, info, warn};

/// Lists physically USB-connected ADB device serials in `device` state.
///
/// Explicitly filters for `usb:` transports via `adb devices -l` so Wireless ADB
/// (`._adb-tls-connect._tcp` / `ip:port`) NEVER overwrites the wired USB `adb reverse`
/// tunnel with a high-jitter Wi-Fi TLS tunnel!
pub async fn adb_connected_serials() -> Vec<String> {
    adb_serials().await.unwrap_or_default()
}

/// An `adb` whose server hangs answers nobody.
const ADB_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// [`adb_connected_serials`], `None` when `adb` did not say.
pub async fn adb_serials() -> Option<Vec<String>> {
    let mut adb = Command::new("adb");
    adb.args(["devices", "-l"]).stdin(Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(ADB_LIMIT, adb.output()).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let serials = text
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut cols = line.split_whitespace();
            let serial = cols.next()?;
            let state = cols.next()?;
            if state != "device" {
                return None;
            }
            // Reject Wireless Debugging / TCP ADB serials; only bind true wired USB transports.
            if serial.contains("._adb-tls-connect.") || serial.contains(':') {
                return None;
            }
            let has_usb = cols.any(|tok| tok.starts_with("usb:"));
            if has_usb {
                Some(serial.to_string())
            } else {
                None
            }
        })
        .collect();
    Some(serials)
}

/// Sets up `adb reverse tcp:<port> tcp:<port>` on all USB-connected Android devices
/// so the tablet/phone can reach `lume-sidecar` at `127.0.0.1:<port>` with <10 ms
/// wired USB latency while charging.
pub async fn setup_adb_reverse(port: u16) -> Vec<String> {
    let serials = adb_connected_serials().await;
    let mut active = Vec::new();
    let spec = format!("tcp:{port}");
    for serial in serials {
        match Command::new("adb")
            .args(["-s", &serial, "reverse", &spec, &spec])
            .stdin(Stdio::null())
            .output()
            .await
        {
            Ok(o) if o.status.success() => {
                info!(%serial, port, "USB Sidecar ready via adb reverse (127.0.0.1:{port})");
                active.push(serial);
            }
            Ok(o) => {
                warn!(
                    %serial,
                    stderr = %String::from_utf8_lossy(&o.stderr).trim(),
                    "adb reverse failed"
                );
            }
            Err(e) => debug!(%serial, error = %e, "adb not available"),
        }
    }
    active
}

pub async fn remove_adb_reverse(serials: &[String], port: u16) {
    let spec = format!("tcp:{port}");
    for serial in serials {
        let _ = Command::new("adb")
            .args(["-s", serial, "reverse", "--remove", &spec])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
}

/// Collects candidate host IPv4 addresses (LAN + Tailscale) for the Android peer.
pub async fn discover_host_ips(include_loopback: bool) -> Vec<String> {
    let mut ips = Vec::new();
    if include_loopback {
        ips.push("127.0.0.1".to_string());
    }

    if let Ok(out) = Command::new("ip")
        .args(["-4", "-o", "addr", "show", "scope", "global"])
        .stdin(Stdio::null())
        .output()
        .await
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        let mut lan = Vec::new();
        let mut tailscale = Vec::new();
        for line in text.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 4 {
                continue;
            }
            let iface = parts[1];
            let cidr = parts[3];
            let Some(ip) = cidr.split('/').next() else {
                continue;
            };
            if iface.starts_with("docker")
                || iface.starts_with("br-")
                || iface.starts_with("virbr")
                || iface.starts_with("veth")
            {
                continue;
            }
            if iface.starts_with("tailscale") || ip.starts_with("100.") {
                tailscale.push(ip.to_string());
            } else {
                lan.push(ip.to_string());
            }
        }
        // Prefer direct LAN first, then Tailscale.
        ips.extend(lan);
        ips.extend(tailscale);
    }

    ips.dedup();
    ips
}

/// Topic of the Lume Connect bus that tells the paired devices where the Sidecar listens.
pub const HOSTS_TOPIC: &str = lume_protocol::SIDECAR_HOSTS_TOPIC;

/// The addresses to tell for a listener on `bind`: all the discovered ones when it listens on
/// every interface, only its own when it listens on one, none when it listens only on loopback
/// (USB through `adb reverse`, which the app tries first anyway).
pub fn announced_ips(bind: std::net::IpAddr, discovered: &[String]) -> Vec<String> {
    if bind.is_loopback() {
        Vec::new()
    } else if bind.is_unspecified() {
        discovered
            .iter()
            .filter(|ip| ip.parse::<std::net::IpAddr>().is_ok_and(|a| !a.is_loopback()))
            .cloned()
            .collect()
    } else {
        vec![bind.to_string()]
    }
}

/// The payload of [`HOSTS_TOPIC`]: LAN first, then Tailscale, and the port. `protocol` lets an app
/// that speaks another version of the Sidecar say so before connecting.
pub fn hosts_payload(ips: &[String], port: u16) -> serde_json::Value {
    serde_json::json!({
        "host_ips": ips,
        "port": port,
        "protocol": crate::protocol::STREAM_VERSION,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_announced_follows_the_bind() {
        let found = vec!["192.168.0.10".to_string(), "100.85.1.2".to_string()];
        assert!(announced_ips("127.0.0.1".parse().unwrap(), &found).is_empty());
        assert_eq!(announced_ips("0.0.0.0".parse().unwrap(), &found), found);
        assert_eq!(
            announced_ips("100.85.1.2".parse().unwrap(), &found),
            vec!["100.85.1.2".to_string()]
        );
        let with_loop = vec!["127.0.0.1".to_string(), "192.168.0.10".to_string()];
        assert_eq!(
            announced_ips("0.0.0.0".parse().unwrap(), &with_loop),
            vec!["192.168.0.10".to_string()]
        );
    }

    #[test]
    fn the_payload_carries_ips_port_and_protocol() {
        let p = hosts_payload(&["192.168.0.10".into()], 4785);
        assert_eq!(p["host_ips"][0], "192.168.0.10");
        assert_eq!(p["port"], 4785);
        assert_eq!(p["protocol"], 3);
    }
}
