//! Where the Sidecar listens: the loopback (the cable, `adb reverse`), the home network and
//! Tailscale, each tied to its interface. Never a virtual machine's or a container's bridge,
//! Bluetooth or another VPN: the home network is a card of this computer, whatever its name, with a
//! default route and a private address. What is left out is told, and why ([`Nets`]).
//!
//! The way a device came is the interface it came in through, not the address it says it has.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{info, warn};

/// How a connection came in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Way {
    Cable,
    /// The home network.
    Wifi,
    Tailscale,
}

/// A connection, who dialled and how it came in.
pub type Incoming = (TcpStream, SocketAddr, Way);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Interface {
    pub index: u32,
    pub name: String,
    pub way: Way,
    pub ips: Vec<Ipv4Addr>,
}

/// Why a network with a private address is not listened on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LeftOut {
    /// A card with no default route: a cable straight to another computer, for one.
    NoDefaultRoute,
    /// A VPN, a bridge, a container: not a card.
    NotACard,
}

/// The networks there are now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Nets {
    pub heard: Vec<Interface>,
    pub left_out: Vec<(String, LeftOut)>,
}

/// The addresses to tell the devices: the home network before Tailscale.
pub fn addresses(nets: &[Interface]) -> Vec<String> {
    let of = |way| nets.iter().filter(move |n| n.way == way).flat_map(|n| &n.ips);
    of(Way::Wifi).chain(of(Way::Tailscale)).map(Ipv4Addr::to_string).collect()
}

/// The home network and Tailscale, out of `ip -4 -j route show default` and `ip -4 -j addr show`.
/// Home is what has a default route and a private address and is a `card`. A VPN is not one, but
/// some have a name to be told by, too.
fn parse(routes: &Value, addrs: &Value, card: impl Fn(&str) -> bool) -> Nets {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let vpn = |d: &str| ["tun", "tap", "wg", "ppp", "bnep"].iter().any(|p| d.starts_with(p));
    let default: BTreeSet<String> =
        list(routes).iter().filter_map(|r| r["dev"].as_str()).map(str::to_string).collect();
    let mut nets = Nets::default();
    let heard = list(addrs)
        .iter()
        .filter_map(|a| {
            let name = a["ifname"].as_str()?;
            let index = u32::try_from(a["ifindex"].as_u64()?).ok()?;
            let ips = list(&a["addr_info"])
                .iter()
                .filter_map(|i| i["local"].as_str()?.parse::<Ipv4Addr>().ok())
                .collect::<Vec<_>>();
            let (way, ips) = if name.starts_with("tailscale") {
                (Way::Tailscale, ips)
            } else {
                let ips: Vec<_> = ips.into_iter().filter(Ipv4Addr::is_private).collect();
                let why = match (card(name) && !vpn(name), default.contains(name)) {
                    (true, true) => None,
                    (true, false) => Some(LeftOut::NoDefaultRoute),
                    (false, true) => Some(LeftOut::NotACard),
                    // A bridge of virtual machines or containers: nobody expects it there.
                    (false, false) => return None,
                };
                if let Some(why) = why {
                    if !ips.is_empty() {
                        nets.left_out.push((name.to_string(), why));
                    }
                    return None;
                }
                (Way::Wifi, ips)
            };
            (!ips.is_empty()).then(|| Interface { index, name: name.to_string(), way, ips })
        })
        .collect();
    nets.heard = heard;
    nets.heard.sort();
    nets.left_out.sort();
    nets
}

/// Whether `name` is a network card (PCI, USB, the virtual one of a virtual machine): what is made
/// in software (tunnels, bridges, containers' links) has no device behind it.
fn is_card(name: &str) -> bool {
    !name.contains('/') && std::path::Path::new("/sys/class/net").join(name).join("device").exists()
}

/// The interfaces there are now; `None` when `ip` could not say.
pub async fn now() -> Option<Nets> {
    let ip = |args: &'static [&'static str]| async move {
        let out = Command::new("ip").args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().await.ok()?;
        out.status.success().then_some(())?;
        // With nothing to show some versions print nothing at all.
        if out.stdout.iter().all(u8::is_ascii_whitespace) {
            return Some(Value::Array(Vec::new()));
        }
        serde_json::from_slice::<Value>(&out.stdout).ok()
    };
    let (routes, addrs) = tokio::join!(
        ip(&["-4", "-j", "route", "show", "default"]),
        ip(&["-4", "-j", "addr", "show"])
    );
    Some(parse(&routes?, &addrs?, is_card))
}

/// Connections waiting for the server to take them.
const QUEUE: usize = 1;

/// The one address asked for (`LUME_SIDECAR_BIND`, test benches), instead of the interfaces.
/// There an address proves nothing: what is not the loopback counts as the home network.
pub fn listen_fixed(listener: TcpListener) -> mpsc::Receiver<Incoming> {
    let (tx, rx) = mpsc::channel(QUEUE);
    tokio::spawn(take(listener, None, tx));
    rx
}

/// Listens for the cable, and keeps listening on the home network and Tailscale as they come and
/// go (`nets` says which there are). An error only when the cable's cannot be had: another
/// Sidecar is running.
pub fn listen(port: u16) -> std::io::Result<(mpsc::Receiver<Incoming>, watch::Receiver<Nets>)> {
    let lo = std::fs::read_to_string("/sys/class/net/lo/ifindex")?;
    let lo: u32 = lo.trim().parse().map_err(std::io::Error::other)?;
    let cable = tied(lo, Ipv4Addr::LOCALHOST, port)?;
    let (tx, rx) = mpsc::channel(QUEUE);
    let (nets_tx, nets_rx) = watch::channel(Nets::default());
    tokio::spawn(take(cable, Some(Way::Cable), tx.clone()));
    tokio::spawn(follow(port, tx, nets_tx));
    Ok((rx, nets_rx))
}

fn tied(ifindex: u32, ip: Ipv4Addr, port: u16) -> std::io::Result<TcpListener> {
    TcpListener::from_std(lume_secure::listen::listen_on_interface(ifindex, SocketAddrV4::new(ip, port))?)
}

async fn follow(port: u16, tx: mpsc::Sender<Incoming>, nets: watch::Sender<Nets>) {
    /// Also without word from the kernel.
    const LOOK: Duration = Duration::from_secs(60);
    const RETRY: Duration = Duration::from_secs(5);
    let (moved_tx, mut moved) = mpsc::channel::<()>(1);
    let watcher = tokio::spawn(watch_network(moved_tx));
    let mut open: BTreeMap<(u32, Way), JoinHandle<()>> = BTreeMap::new();
    while !tx.is_closed() {
        let mut wait = LOOK;
        if let Some(Nets { heard: there, left_out }) = now().await {
            open.retain(|(index, way), task| {
                let keep = there.iter().any(|n| n.index == *index && n.way == *way) && !task.is_finished();
                if !keep {
                    task.abort();
                }
                keep
            });
            for n in &there {
                if open.contains_key(&(n.index, n.way)) {
                    continue;
                }
                match tied(n.index, Ipv4Addr::UNSPECIFIED, port) {
                    Ok(l) => {
                        info!(interface = %n.name, way = ?n.way, port, "Sidecar listens");
                        open.insert((n.index, n.way), tokio::spawn(take(l, Some(n.way), tx.clone())));
                    }
                    Err(e) => {
                        warn!(interface = %n.name, port, error = %e, "the Sidecar cannot listen here");
                        wait = RETRY;
                    }
                }
            }
            let heard = there.into_iter().filter(|n| open.contains_key(&(n.index, n.way))).collect();
            let now = Nets { heard, left_out };
            nets.send_if_modified(|old| {
                if now.left_out != old.left_out {
                    for (interface, why) in &now.left_out {
                        info!(%interface, ?why, "the Sidecar does not listen on this network");
                    }
                }
                let new = *old != now;
                *old = now;
                new
            });
        } else {
            // What is open stays: an `ip` that failed does not mean the network went.
            wait = RETRY;
        }
        tokio::select! {
            Some(()) = moved.recv() => {
                // A change comes as several lines.
                tokio::time::sleep(Duration::from_millis(500)).await;
                let _ = moved.try_recv();
            }
            () = tokio::time::sleep(wait) => {}
            () = tx.closed() => {}
        }
    }
    watcher.abort();
    open.into_values().for_each(|t| t.abort());
}

/// Says when an interface, an address or a route changes (the kernel pushes it).
async fn watch_network(tx: mpsc::Sender<()>) {
    let mut wait = 1;
    loop {
        let child = Command::new("ip")
            .args(["-4", "-o", "monitor", "link", "address", "route"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        if let Ok(mut child) = child
            && let Some(mut out) = child.stdout.take()
        {
            let mut buf = [0u8; 4096];
            while out.read(&mut buf).await.is_ok_and(|n| n > 0) {
                wait = 1;
                // Full: a look is due already.
                let _ = tx.try_send(());
            }
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
        wait = (wait * 2).min(60);
        let _ = tx.try_send(());
    }
}

async fn take(listener: TcpListener, way: Option<Way>, tx: mpsc::Sender<Incoming>) {
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => {
                let way = way.unwrap_or(if is_loopback(peer.ip()) { Way::Cable } else { Way::Wifi });
                if tx.send((stream, peer, way)).await.is_err() {
                    return;
                }
            }
            Err(e) => {
                // Out of descriptors (EMFILE) or a connection reset before it was taken: wait a
                // little and go on, the listener stays up.
                warn!(error = %e, "accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

fn is_loopback(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn addr(index: u32, name: &str, ip: &str) -> Value {
        json!({"ifindex": index, "ifname": name, "addr_info": [{"family": "inet", "local": ip}]})
    }

    #[test]
    fn only_the_home_network_and_tailscale() {
        let routes = json!([{"dst": "default", "dev": "wlan0"}, {"dst": "default", "dev": "tun0"}]);
        let addrs = json!([
            addr(1, "lo", "127.0.0.1"),
            addr(3, "wlan0", "192.168.0.10"),
            addr(4, "tailscale0", "100.85.1.2"),
            addr(5, "virbr0", "192.168.122.1"),
            addr(6, "docker0", "172.17.0.1"),
            addr(7, "bnep0", "192.168.44.2"),
            addr(8, "tun0", "10.8.0.2"),
        ]);
        let nets = parse(&routes, &addrs, |n| n == "wlan0").heard;
        let seen: Vec<_> = nets.iter().map(|n| (n.name.as_str(), n.index, n.way)).collect();
        assert_eq!(seen, [("wlan0", 3, Way::Wifi), ("tailscale0", 4, Way::Tailscale)]);
        assert_eq!(addresses(&nets), ["192.168.0.10", "100.85.1.2"]);
    }

    #[test]
    fn a_public_address_or_no_route_is_not_home() {
        let addrs = json!([addr(3, "eth0", "203.0.113.5"), addr(4, "eth1", "192.168.5.1")]);
        let nets = parse(&json!([{"dev": "eth0"}]), &addrs, |_| true);
        assert_eq!(nets.heard, []);
        assert_eq!(nets.left_out, [("eth1".to_string(), LeftOut::NoDefaultRoute)], "and it is told");
        assert_eq!(parse(&Value::Null, &Value::Null, |_| true), Nets::default());
    }

    /// The Bluetooth adapter behind it may make it look like a card.
    #[test]
    fn bluetooth_is_not_the_home_network() {
        let routes = json!([{"dst": "default", "dev": "bnep0"}]);
        assert_eq!(parse(&routes, &json!([addr(7, "bnep0", "192.168.44.2")]), |_| true).heard, []);
    }

    /// A VPN that takes the default route, whatever it is called.
    #[test]
    fn a_vpn_is_not_the_home_network_by_any_name() {
        let names = ["mullvad0", "nordlynx", "ztabcdef12", "proton0", "CloudflareWARP", "wg0", "ipsec0"];
        let routes: Vec<_> = names.iter().map(|n| json!({"dst": "default", "dev": n})).collect();
        let addrs: Vec<_> = names.iter().zip(1..).map(|(n, i)| addr(i, n, "10.64.0.2")).collect();
        let nets = parse(&routes.into(), &addrs.into(), |_| false);
        assert_eq!(nets.heard, []);
        assert_eq!(nets.left_out.len(), names.len());
        assert!(!is_card("lo") && !is_card("../lo"));
    }

    #[tokio::test]
    async fn a_second_sidecar_on_the_same_port_is_told() {
        // A free port, let go of just before.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (mut rx, _nets) = listen(port).unwrap();
        assert!(listen(port).is_err());
        let _dial = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (_, _, way) = rx.recv().await.unwrap();
        assert_eq!(way, Way::Cable);
    }
}
