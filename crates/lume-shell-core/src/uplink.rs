//! Which path the machine uses to reach the internet (Wi-Fi, wired NIC, or USB
//! phone tethering) and switching between them (Uplink.qml).
//!
//! NetworkManager assigns the same default route metric (100) to every ethernet
//! device, and USB tethering is an ethernet device. When a cable and a phone
//! are plugged in together, the two default routes tie and kernel ordering
//! decides. Switching therefore disconnects the unwanted paths via
//! `scripts/net-via.sh` instead of racing metrics, keeping the shell and CLI
//! policy in one place.
//!
//! Nothing runs at rest: [`watch`] subscribes to NetworkManager D-Bus signals
//! only while the returned stream is alive, and aborts its task immediately on
//! drop.

use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::process::Command;
use tokio::sync::mpsc;

use crate::dbus::{self, Changes};
use crate::net;

const NM: &str = "org.freedesktop.NetworkManager";

/// A selectable internet path shown in the Uplink island.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Wifi,
    Lan,
    Tether,
}

impl Kind {
    /// Argument expected by `net-via.sh` (`"wifi"`, `"lan"`, `"cel"`).
    pub fn mode(self) -> &'static str {
        match self {
            Kind::Wifi => "wifi",
            Kind::Lan => "lan",
            Kind::Tether => "cel",
        }
    }
}

/// Availability and live status of one uplink path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub kind: Kind,
    /// True when the interface exists at all (e.g. a phone in MTP mode has none).
    pub present: bool,
    /// True when the path can be picked right now.
    pub usable: bool,
    /// True when this path currently carries the default IPv4 route.
    pub active: bool,
    /// Kernel interface name, if present.
    pub iface: String,
    /// Short status string shown on the row (SSID, iface name, or why unusable).
    pub detail: String,
}

/// Snapshot of all uplink paths and the active default route.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub routes: Vec<Route>,
    /// True when more than one default route shares the winning metric.
    pub tie: bool,
    /// Which path currently carries the default route.
    pub current: net::Path,
}

impl Status {
    /// Returns the route entry for `kind`, if present in this snapshot.
    pub fn route(&self, kind: Kind) -> Option<&Route> {
        self.routes.iter().find(|r| r.kind == kind)
    }
}

struct Dev {
    iface: String,
    state: u32,
    gw: String,
}

/// Usable = has a link (NM state >= 30), and if already connected (100) it
/// must have an IPv4 gateway — a duplicate-IP conflict on the LAN leaves a
/// device at state 100 with no gateway, unable to route anywhere.
fn is_usable(state: u32, gw: &str) -> bool {
    state >= 30 && !(state == 100 && (gw.is_empty() || gw == "0.0.0.0"))
}

fn parse_default_routes(text: &str) -> (String, bool) {
    let lines: Vec<Vec<&str>> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.split_whitespace().collect())
        .collect();
    let after = |tokens: &[&str], key: &str| {
        tokens
            .iter()
            .position(|w| *w == key)
            .and_then(|i| tokens.get(i + 1))
            .map(|s| (*s).to_string())
    };
    let Some(first) = lines.first() else {
        return (String::new(), false);
    };
    let metric = |tokens: &[&str]| after(tokens, "metric").and_then(|m| m.parse::<u32>().ok()).unwrap_or(0);
    // iproute2 prints the FIB in metric order, so the first line is the winner.
    let tie = lines.len() > 1 && metric(&lines[0]) == metric(&lines[1]);
    (after(first, "dev").unwrap_or_default(), tie)
}

async fn default_routes() -> (String, bool) {
    let out = Command::new("ip")
        .args(["-4", "route", "show", "default"])
        .stdin(Stdio::null())
        .output()
        .await;
    let Ok(out) = out else {
        return (String::new(), false);
    };
    parse_default_routes(&String::from_utf8_lossy(&out.stdout))
}

fn build_status(
    wifi_enabled: bool,
    ssid: String,
    wifi: Option<Dev>,
    lan: Option<Dev>,
    tether: Option<Dev>,
    default_dev: String,
    tie: bool,
) -> Status {
    let is = |d: &Option<Dev>| d.as_ref().is_some_and(|d| !default_dev.is_empty() && d.iface == default_dev);
    let current = if default_dev.is_empty() {
        net::Path::None
    } else if is(&tether) {
        net::Path::Tether
    } else if is(&lan) {
        net::Path::Lan
    } else if is(&wifi) {
        net::Path::Wifi
    } else {
        net::Path::Other
    };

    // Radio off is recoverable (`net-via.sh wifi` turns it back on), so Wi-Fi
    // stays selectable whenever an adapter exists.
    let wifi_route = Route {
        kind: Kind::Wifi,
        present: wifi.is_some(),
        usable: wifi.is_some(),
        active: current == net::Path::Wifi,
        iface: wifi.as_ref().map(|d| d.iface.clone()).unwrap_or_default(),
        detail: if !wifi_enabled {
            "radio off".to_string()
        } else if !ssid.is_empty() {
            ssid
        } else {
            "not connected".to_string()
        },
    };

    let lan_usable = lan.as_ref().is_some_and(|d| is_usable(d.state, &d.gw));
    let lan_detail = match &lan {
        None => "no port".to_string(),
        Some(d) if lan_usable => d.iface.clone(),
        Some(d) if d.state >= 100 => "no gateway".to_string(),
        Some(_) => "no cable".to_string(),
    };
    let lan_route = Route {
        kind: Kind::Lan,
        present: lan.is_some(),
        usable: lan_usable,
        active: current == net::Path::Lan,
        iface: lan.as_ref().map(|d| d.iface.clone()).unwrap_or_default(),
        detail: lan_detail,
    };

    let tether_usable = tether.as_ref().is_some_and(|d| is_usable(d.state, &d.gw));
    let tether_detail = match &tether {
        None => "tethering off".to_string(),
        Some(d) if tether_usable => d.iface.clone(),
        Some(d) if d.state >= 100 => "no gateway".to_string(),
        Some(_) => "no link".to_string(),
    };
    let tether_route = Route {
        kind: Kind::Tether,
        present: tether.is_some(),
        usable: tether_usable,
        active: current == net::Path::Tether,
        iface: tether.as_ref().map(|d| d.iface.clone()).unwrap_or_default(),
        detail: tether_detail,
    };

    Status { routes: vec![wifi_route, lan_route, tether_route], tie, current }
}

async fn read_nm(conn: &zbus::Connection) -> (bool, String, Option<Dev>, Option<Dev>, Option<Dev>) {
    let nm = dbus::props(conn, NM, "/org/freedesktop/NetworkManager", NM).await;
    let wifi_enabled = dbus::b(&nm, "WirelessEnabled");
    let mut ssid = String::new();
    let (mut tether, mut lan, mut wifi): (Option<Dev>, Option<Dev>, Option<Dev>) = (None, None, None);

    for dev_path in dbus::paths(&nm, "Devices") {
        let d = dbus::props(conn, NM, &dev_path, "org.freedesktop.NetworkManager.Device").await;
        let kind = dbus::u(&d, "DeviceType");
        if kind != 1 && kind != 2 {
            continue;
        }
        let st = dbus::u(&d, "State");
        let ip4 = dbus::path(&d, "Ip4Config");
        let gw = if ip4.len() > 1 {
            dbus::s(&dbus::props(conn, NM, &ip4, "org.freedesktop.NetworkManager.IP4Config").await, "Gateway")
        } else {
            String::new()
        };
        let dev = Dev { iface: dbus::s(&d, "Interface"), state: st, gw };
        let better = |slot: &Option<Dev>| slot.as_ref().is_none_or(|o| st > o.state);

        if kind == 1 {
            // Tethered phones are identified by driver because interface names
            // vary by USB port and MAC addresses are randomized per session.
            let drv = dbus::s(&d, "Driver");
            if matches!(drv.as_str(), "rndis_host" | "cdc_ncm" | "cdc_ether" | "ipheth") {
                if better(&tether) {
                    tether = Some(dev);
                }
            } else if st > 10 && better(&lan) {
                // st > 10 drops unmanaged devices (e.g. Docker veth pairs).
                lan = Some(dev);
            }
        } else {
            if st == 100 {
                let w = dbus::props(conn, NM, &dev_path, "org.freedesktop.NetworkManager.Device.Wireless").await;
                let ap = dbus::path(&w, "ActiveAccessPoint");
                if ap.len() > 1 {
                    let a = dbus::props(conn, NM, &ap, "org.freedesktop.NetworkManager.AccessPoint").await;
                    ssid = String::from_utf8_lossy(&dbus::bytes(&a, "Ssid")).into_owned();
                }
            }
            if better(&wifi) {
                wifi = Some(dev);
            }
        }
    }

    (wifi_enabled, ssid, wifi, lan, tether)
}

async fn read_with(conn: &zbus::Connection) -> Status {
    let ((wifi_enabled, ssid, wifi, lan, tether), (default_dev, tie)) = tokio::join!(read_nm(conn), default_routes());
    build_status(wifi_enabled, ssid, wifi, lan, tether, default_dev, tie)
}

/// Reads the current uplink status once from NetworkManager D-Bus and the IPv4
/// default routing table.
pub async fn read() -> Status {
    let Ok(conn) = zbus::Connection::system().await else {
        return build_status(false, String::new(), None, None, None, String::new(), false);
    };
    read_with(&conn).await
}

/// Stream returned by [`watch`]; aborts its watcher task immediately on drop so
/// closing the island leaves zero background work.
struct WatchStream {
    rx: mpsc::Receiver<Status>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for WatchStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl futures_util::Stream for WatchStream {
    type Item = Status;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

/// Streams uplink status changes for as long as the stream is consumed.
///
/// Performs an initial read, then re-reads on NetworkManager D-Bus signals
/// (with a second read 600 ms later so the routing table has settled, matching
/// `net.rs`). Dropping the stream stops the watcher immediately.
pub fn watch() -> impl futures_util::Stream<Item = Status> + Unpin + Send + 'static {
    let (tx, rx) = mpsc::channel(4);
    let task = tokio::spawn(async move {
        let mut last: Option<Status> = None;
        loop {
            let Ok(conn) = zbus::Connection::system().await else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let initial = read_with(&conn).await;
            if last.as_ref() != Some(&initial) {
                last = Some(initial.clone());
                if tx.send(initial).await.is_err() {
                    return;
                }
            }
            let Some(mut changes) = Changes::new(&conn, NM, Duration::from_millis(150)).await else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            // NetworkManager signals every change; the route table settles a
            // moment after the device does, so read again 600 ms later.
            while changes.next().await.is_some() {
                let first = read_with(&conn).await;
                if last.as_ref() != Some(&first) {
                    last = Some(first.clone());
                    if tx.send(first).await.is_err() {
                        return;
                    }
                }
                tokio::time::sleep(Duration::from_millis(600)).await;
                let settled = read_with(&conn).await;
                if last.as_ref() != Some(&settled) {
                    last = Some(settled.clone());
                    if tx.send(settled).await.is_err() {
                        return;
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    WatchStream { rx, task }
}

fn script_path() -> PathBuf {
    crate::shell::script_path("net-via.sh")
}

fn parse_error_stderr(stderr: &str) -> String {
    stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.strip_prefix('!').map_or(l, str::trim_start))
        .filter(|l| !l.is_empty())
        .unwrap_or("could not switch")
        .to_string()
}

/// Switches the active internet path via `scripts/net-via.sh <mode>`, where
/// `mode` is `"wifi"`, `"lan"`, `"cel"`, or `"auto"`.
pub async fn use_path(mode: &str) -> Result<(), String> {
    let out = Command::new(script_path())
        .arg(mode)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await;
    match out {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => {
            let msg = parse_error_stderr(&String::from_utf8_lossy(&o.stderr));
            log::warn!("uplink: net-via.sh {mode} failed: {msg}");
            Err(msg)
        }
        Err(err) => {
            log::warn!("uplink: failed to spawn net-via.sh {mode}: {err}");
            Err("could not switch".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usable_checks_link_and_gateway() {
        assert!(!is_usable(20, ""));
        assert!(is_usable(30, ""));
        assert!(is_usable(70, ""));
        assert!(!is_usable(100, ""));
        assert!(!is_usable(100, "0.0.0.0"));
        assert!(is_usable(100, "192.0.2.1"));
    }

    #[test]
    fn default_route_parser_detects_winner_and_tie() {
        assert_eq!(parse_default_routes(""), (String::new(), false));
        let single = "default via 192.0.2.1 dev wlan0 proto dhcp metric 600\n";
        assert_eq!(parse_default_routes(single), ("wlan0".into(), false));
        let distinct = "\
default via 10.0.0.1 dev enp4s0 proto dhcp metric 100
default via 192.0.2.1 dev wlan0 proto dhcp metric 600
";
        assert_eq!(parse_default_routes(distinct), ("enp4s0".into(), false));
        let tied = "\
default via 10.0.0.1 dev enp4s0 proto dhcp metric 100
default via 198.51.100.1 dev enp4s0f3u2 proto dhcp metric 100
";
        assert_eq!(parse_default_routes(tied), ("enp4s0".into(), true));
    }

    #[test]
    fn error_stderr_strips_leading_bang() {
        let stderr = "  ! asked for enp4s0, default route is on wlan0\n  ! rolled back: wlan0\n";
        assert_eq!(parse_error_stderr(stderr), "rolled back: wlan0");
        assert_eq!(parse_error_stderr("enp4s0 has no link — cable unplugged?\n"), "enp4s0 has no link — cable unplugged?");
        assert_eq!(parse_error_stderr("   \n"), "could not switch");
    }

    #[test]
    fn build_status_maps_details_and_usability() {
        let status = build_status(
            true,
            "HomeNet".into(),
            Some(Dev { iface: "wlan0".into(), state: 100, gw: "192.0.2.1".into() }),
            Some(Dev { iface: "enp4s0".into(), state: 100, gw: String::new() }),
            None,
            "wlan0".into(),
            false,
        );
        assert_eq!(status.current, net::Path::Wifi);
        let wifi = status.route(Kind::Wifi).unwrap();
        assert!(wifi.present && wifi.usable && wifi.active);
        assert_eq!(wifi.detail, "HomeNet");
        let lan = status.route(Kind::Lan).unwrap();
        assert!(lan.present && !lan.usable && !lan.active);
        assert_eq!(lan.detail, "no gateway");
        let tether = status.route(Kind::Tether).unwrap();
        assert!(!tether.present && !tether.usable && !tether.active);
        assert_eq!(tether.detail, "tethering off");
    }
}
