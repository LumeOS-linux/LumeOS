//! Where the paired devices dial for Universal Control without the cable, and the connections
//! they make ([`crate::channel`]).
//!
//! It listens only while the configuration has a device to wait for, only on the home network's
//! own addresses (the private ones of the interfaces with a default route: never every
//! interface, never a container's or a VPN's) and what comes in by that interface, and tells each of those devices where, over the
//! Lume Connect bus. A connection that has not proved the pairing within [`HANDSHAKE_WAIT`] is
//! closed, and so is one of a device that is not waited for.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::process::Command;
use tokio::sync::{Notify, Semaphore, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::channel::{self, FromDevice, Reader, Sealer, Status, ToDevice, Which};
use crate::rtt::Rtts;

pub const DEFAULT_PORT: u16 = 4786;
/// Topic of the Lume Connect bus that tells a device where this listens.
pub const HOSTS_TOPIC: &str = "universal_hosts";
/// 2: proved with the key of the pair, no more with the token.
pub const PROTOCOL: u32 = 2;
const HANDSHAKE_WAIT: Duration = Duration::from_secs(1);
/// Connections still proving themselves at once; more are closed.
const MAX_PENDING: usize = 8;
/// Messages waiting for a device: about a second of motion. A device further behind than that is
/// not there any more.
const QUEUE: usize = 256;
/// During a visit the device is asked for a sign of life this often, and gone after this long
/// without one: the pointer comes back to the desktop.
pub(crate) const VISIT_PING: Duration = Duration::from_millis(250);
const VISIT_SILENCE: Duration = Duration::from_millis(1200);
const IDLE_PING: Duration = Duration::from_secs(25);
const IDLE_SILENCE: Duration = Duration::from_secs(40);
/// While the device is on its cable.
const REST_PING: Duration = Duration::from_secs(600);
const REST_SILENCE: Duration = Duration::from_secs(630);
/// Expedited forwarding: Wi-Fi (WMM) sends it ahead of bulk traffic.
static TOS: libc::c_int = 0xb8;

/// What only this desktop and each device know (`lumed`'s `pair_keys`). Never the pairing token:
/// the relay has that one too, and whoever has it could be the desktop to the device.
pub trait Keys: Send + Sync {
    /// The key for this of `peer`, and which of its keys made it. Asked at each handshake.
    fn key(&self, peer: &str) -> Option<(KeyId, [u8; 32])>;
    /// Whether that is still its key.
    fn is_current(&self, peer: &str, id: &KeyId) -> bool;
    /// Told after any of them came, went or was replaced.
    fn changed(&self) -> watch::Receiver<u64>;
}

pub type KeyId = [u8; 8];

#[derive(Clone)]
pub struct Options {
    /// Without it nothing listens and nobody is told where to dial.
    pub keys: Option<Arc<dyn Keys>>,
    pub port: u16,
    /// Only this address, whatever the network (`LUME_UNIVERSAL_NET_BIND`; test benches).
    pub bind: Option<IpAddr>,
    /// Told to the devices instead of the addresses listened on (`LUME_UNIVERSAL_NET_ANNOUNCE`:
    /// an emulator has the host at another one).
    pub announce: Option<IpAddr>,
    /// `lumed`'s local socket, to tell the devices where to dial.
    pub lumed: PathBuf,
    /// Told by `lumed` each time a paired device comes online.
    pub online: Arc<Notify>,
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("keys", &self.keys.is_some())
            .field("port", &self.port)
            .field("bind", &self.bind)
            .field("announce", &self.announce)
            .field("lumed", &self.lumed)
            .finish_non_exhaustive()
    }
}

impl Options {
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Self {
            keys: None,
            port: var("LUME_UNIVERSAL_NET_PORT").and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_PORT),
            bind: var("LUME_UNIVERSAL_NET_BIND").and_then(|v| v.parse().ok()),
            announce: var("LUME_UNIVERSAL_NET_ANNOUNCE").and_then(|v| v.parse().ok()),
            lumed: var("LUME_SOCKET")
                .map(PathBuf::from)
                .or_else(|| var("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("lume-connect.sock")))
                .unwrap_or_default(),
            online: Arc::default(),
        }
    }
}

#[derive(Debug)]
pub enum Event {
    /// Device `peer` (its pairing id) proved itself on connection `id`.
    Up { peer: String, id: u64, tx: mpsc::Sender<ToDevice> },
    Status { peer: String, id: u64, status: Status },
    HidGone { peer: String, id: u64, which: Which },
    Down { peer: String, id: u64 },
}

/// Listens for the devices named on `peers`, until every receiver of `events` is gone.
pub async fn serve(opts: Options, mut peers: watch::Receiver<BTreeSet<String>>, events: mpsc::Sender<Event>) {
    let Some(keys) = opts.keys.clone() else {
        info!("no keys shared with the devices: Universal Control only over the cable");
        return;
    };
    let mut rekeyed = keys.changed();
    let shared = Arc::new(Shared {
        keys: keys.clone(),
        peers: peers.clone(),
        events: events.clone(),
        pending: Semaphore::new(MAX_PENDING),
        next: AtomicU64::new(1),
    });
    let (net_tx, mut net_rx) = mpsc::channel::<()>(1);
    let mut watcher: Option<JoinHandle<()>> = None;
    let mut open: BTreeMap<Place, JoinHandle<()>> = BTreeMap::new();
    let mut told: (BTreeSet<String>, BTreeSet<IpAddr>) = Default::default();
    let mut teller: Option<JoinHandle<()>> = None;
    loop {
        rekeyed.mark_unchanged();
        // One without a key comes by the cable alone, and is told nothing.
        let wanted: BTreeSet<String> =
            peers.borrow_and_update().iter().filter(|p| keys.key(p).is_some()).cloned().collect();
        let want: BTreeSet<Place> = if wanted.is_empty() {
            BTreeSet::new()
        } else if let Some(ip) = opts.bind {
            BTreeSet::from([(ip, None)])
        } else {
            home_addresses().await
        };
        if wanted.is_empty() || opts.bind.is_some() {
            if let Some(w) = watcher.take() {
                w.abort();
            }
        } else if watcher.is_none() {
            watcher = Some(tokio::spawn(watch_network(net_tx.clone())));
        }
        open.retain(|place, task| {
            let keep = want.contains(place) && !task.is_finished();
            if !keep {
                task.abort();
            }
            keep
        });
        let mut retry = false;
        for place in &want {
            if open.contains_key(place) {
                continue;
            }
            let ip = place.0;
            match bind(place, opts.port) {
                Ok(l) => {
                    info!(%ip, port = opts.port, "Universal Control listens for paired devices");
                    open.insert(place.clone(), tokio::spawn(listen(l, shared.clone())));
                }
                Err(e) => {
                    warn!(%ip, port = opts.port, error = %e, "cannot listen for Universal Control");
                    retry = true;
                }
            }
        }
        let now = (wanted, open.keys().map(|p| p.0).collect::<BTreeSet<_>>());
        if now != told {
            // Devices no longer waited for are told that nothing listens.
            let gone: Vec<String> = told.0.difference(&now.0).cloned().collect();
            let mut say: Vec<(String, Value)> = gone.into_iter().map(|p| (p, payload(&BTreeSet::new(), opts.port))).collect();
            let say_at = match opts.announce {
                Some(ip) if !now.1.is_empty() => BTreeSet::from([ip]),
                _ => now.1.clone(),
            };
            say.extend(now.0.iter().map(|p| (p.clone(), payload(&say_at, opts.port))));
            if let Some(t) = teller.take() {
                t.abort();
            }
            teller = Some(tokio::spawn(tell(opts.lumed.clone(), say)));
            told = now;
        }
        let again = async {
            if retry {
                tokio::time::sleep(Duration::from_secs(10)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            r = peers.changed() => if r.is_err() { break },
            r = rekeyed.changed() => if r.is_err() { break },
            _ = events.closed() => break,
            Some(()) = net_rx.recv() => {
                // An address change comes as several lines.
                tokio::time::sleep(Duration::from_millis(500)).await;
                let _ = net_rx.try_recv();
            }
            _ = again => {}
        }
    }
    for t in open.into_values().chain(watcher).chain(teller) {
        t.abort();
    }
}

/// An address, and the interface it is of.
type Place = (IpAddr, Option<String>);

/// Bound to the interface too: an address alone also answers what comes in by another one, a VPN
/// or a container's bridge.
fn bind((ip, dev): &Place, port: u16) -> std::io::Result<TcpListener> {
    let s = if ip.is_ipv4() { TcpSocket::new_v4() } else { TcpSocket::new_v6() }?;
    s.set_reuseaddr(true)?;
    if let Some(dev) = dev {
        s.bind_device(Some(dev.as_bytes()))?;
    }
    s.bind(SocketAddr::new(*ip, port))?;
    s.listen(64)
}

fn payload(ips: &BTreeSet<IpAddr>, port: u16) -> Value {
    let ips: Vec<String> = ips.iter().map(IpAddr::to_string).collect();
    json!({ "host_ips": ips, "port": port, "protocol": PROTOCOL })
}

/// Hands the announcements to `lumed`, which keeps the last one of each device for when it comes
/// online. Until `lumed` answers (it may be starting) it is tried again.
async fn tell(sock: PathBuf, say: Vec<(String, Value)>) {
    for (peer, payload) in say {
        let line = json!({ "cmd": "bus_publish", "topic": HOSTS_TOPIC, "payload": payload, "to": peer }).to_string() + "\n";
        let mut wait = 1;
        loop {
            let asked = async {
                let mut s = tokio::net::UnixStream::connect(&sock).await?;
                s.write_all(line.as_bytes()).await?;
                let mut answer = String::new();
                tokio::io::BufReader::new(&mut s).read_line(&mut answer).await
            };
            match tokio::time::timeout(Duration::from_secs(5), asked).await {
                Ok(Ok(n)) if n > 0 => break,
                other => debug!(?other, "lumed did not take where Universal Control listens"),
            }
            tokio::time::sleep(Duration::from_secs(wait)).await;
            wait = (wait * 2).min(60);
        }
    }
}

/// The private IPv4 addresses of the interfaces that have a default route.
async fn home_addresses() -> BTreeSet<Place> {
    let ip = |args: &'static [&'static str]| async move {
        let out = Command::new("ip").args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().await.ok()?;
        serde_json::from_slice::<Value>(&out.stdout).ok()
    };
    let (routes, addrs) = tokio::join!(
        ip(&["-4", "-j", "route", "show", "default"]),
        ip(&["-4", "-j", "addr", "show", "scope", "global"])
    );
    parse_home(&routes.unwrap_or_default(), &addrs.unwrap_or_default())
}

fn parse_home(routes: &Value, addrs: &Value) -> BTreeSet<Place> {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    // A VPN that takes every route is not the home network.
    let vpn = |d: &str| ["tailscale", "tun", "tap", "wg", "ppp"].iter().any(|p| d.starts_with(p));
    let devs: BTreeSet<String> = list(routes)
        .iter()
        .filter_map(|r| r["dev"].as_str())
        .filter(|d| !vpn(d))
        .map(str::to_string)
        .collect();
    list(addrs)
        .iter()
        .filter(|a| a["ifname"].as_str().is_some_and(|n| devs.contains(n)))
        .flat_map(|a| list(&a["addr_info"]).into_iter().map(move |i| (i, a["ifname"].as_str().map(str::to_string))))
        .filter_map(|(i, dev)| Some((i["local"].as_str()?.parse::<Ipv4Addr>().ok()?, dev)))
        .filter(|(ip, _)| ip.is_private())
        .map(|(ip, dev)| (IpAddr::V4(ip), dev))
        .collect()
}

/// Says when an address or a route changes (the kernel pushes it; no polling).
async fn watch_network(tx: mpsc::Sender<()>) {
    let mut wait = 1;
    loop {
        let child = Command::new("ip")
            .args(["-4", "-o", "monitor", "address", "route"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        if let Ok(mut child) = child
            && let Some(out) = child.stdout.take()
        {
            let mut out = tokio::io::BufReader::new(out);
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

struct Shared {
    keys: Arc<dyn Keys>,
    peers: watch::Receiver<BTreeSet<String>>,
    events: mpsc::Sender<Event>,
    pending: Semaphore,
    next: AtomicU64,
}

async fn listen(l: TcpListener, shared: Arc<Shared>) {
    // The connections of an address end with it.
    let mut conns = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            got = l.accept() => match got {
                Ok((s, addr)) => {
                    let shared = shared.clone();
                    conns.spawn(async move {
                        if let Err(why) = connection(s, addr, &shared).await {
                            debug!(%addr, why, "Universal Control connection refused");
                        }
                    });
                }
                Err(e) => {
                    warn!(error = %e, "accept failed");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            },
            Some(_) = conns.join_next() => {}
        }
    }
}

async fn connection(mut s: TcpStream, addr: SocketAddr, shared: &Shared) -> Result<(), String> {
    // Before any key is asked for: one that goes from here on is not missed.
    let mut rekeyed = shared.keys.changed();
    rekeyed.mark_unchanged();
    let mut of = None;
    let keys_of = async {
        let _slot = shared.pending.try_acquire().map_err(|_| "too many at once".to_string())?;
        let key_of = |who: &channel::Hello| {
            if !shared.peers.borrow().contains(&who.device_id) {
                return None;
            }
            let (id, key) = shared.keys.key(&who.device_id)?;
            of = Some(id);
            Some(key)
        };
        tokio::time::timeout(HANDSHAKE_WAIT, channel::accept(&mut s, key_of))
            .await
            .map_err(|_| "handshake not done in time".to_string())?
            .map_err(|e| e.to_string())
    };
    // A key changed: whoever is still proving one begins again.
    let (hello, keys) = tokio::select! {
        biased;
        _ = rekeyed.changed() => return Err("the keys changed".into()),
        r = keys_of => r?,
    };
    let peer = hello.device_id;
    let of = of.ok_or("no key")?;
    let _ = s.set_nodelay(true);
    set_tos(&s);
    let id = shared.next.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel(QUEUE);
    info!(%peer, %addr, id, "device on the sealed channel");
    let up = Event::Up { peer: peer.clone(), id, tx };
    if shared.events.send(up).await.is_err() {
        return Ok(());
    }
    // Dropped with the task too (its listener went): the daemon hears of it either way.
    let gone = Gone {
        event: Some(Event::Down { peer: peer.clone(), id }),
        events: shared.events.clone(),
    };
    let mut peers = shared.peers.clone();
    let revoked = async {
        while shared.keys.is_current(&peer, &of) && rekeyed.changed().await.is_ok() {}
    };
    let why = tokio::select! {
        biased;
        () = revoked => "its key is not that one any more".into(),
        r = talk(s, &keys, rx, &peer, id, &shared.events) => r.err().map_or("closed".into(), |e| e.to_string()),
        _ = peers.wait_for(|p| !p.contains(&peer)) => "not a Universal Control device any more".into(),
    };
    info!(%peer, id, why, "sealed channel over");
    drop(gone);
    Ok(())
}

struct Gone {
    event: Option<Event>,
    events: mpsc::Sender<Event>,
}

impl Drop for Gone {
    fn drop(&mut self) {
        if let Some(e) = self.event.take()
            && let Err(mpsc::error::TrySendError::Full(e)) = self.events.try_send(e)
        {
            let events = self.events.clone();
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move { events.send(e).await });
            }
        }
    }
}

fn set_tos(s: &TcpStream) {
    use std::os::fd::AsRawFd;
    // SAFETY: a valid socket and a c_int of its size; a failure only means no priority.
    unsafe {
        libc::setsockopt(
            s.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_TOS,
            (&raw const TOS).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
}

/// Both ways until something ends it.
async fn talk(
    s: TcpStream,
    keys: &channel::Keys,
    mut rx: mpsc::Receiver<ToDevice>,
    peer: &str,
    id: u64,
    events: &mpsc::Sender<Event>,
) -> std::io::Result<()> {
    let (r, mut w) = s.into_split();
    let mut reader = Reader::new(r, &keys.device);
    let mut sealer = Sealer::new(&keys.desktop);
    let mut resting = false;
    let idle_ping = |resting| if resting { REST_PING } else { IDLE_PING };
    // Of the visit under way.
    let mut visit: Option<Rtts> = None;
    let mut heard = Instant::now();
    let mut next_ping = Instant::now() + IDLE_PING;
    let mut n = 0u32;
    let mut out = Vec::new();
    loop {
        let silence = match (&visit, resting) {
            (Some(_), _) => VISIT_SILENCE,
            (_, true) => REST_SILENCE,
            _ => IDLE_SILENCE,
        };
        tokio::select! {
            m = rx.recv() => {
                let Some(mut m) = m else { return Ok(()) };
                out.clear();
                // What piled up goes in one write; of positions alone, only the last.
                loop {
                    let next = rx.try_recv().ok();
                    if !next.as_ref().is_some_and(|n| supersedes(n, &m)) {
                        match m {
                            ToDevice::Enter => {
                                visit = Some(Rtts::new(peer, "wifi"));
                                heard = Instant::now();
                                next_ping = heard;
                            }
                            ToDevice::Leave => {
                                visit = None;
                                next_ping = Instant::now() + idle_ping(resting);
                            }
                            ToDevice::Rest(on) => {
                                resting = on;
                                // Back from a rest it says at once whether it is there.
                                if visit.is_none() {
                                    heard = Instant::now();
                                    next_ping = if on { heard + REST_PING } else { heard };
                                }
                            }
                            _ => {}
                        }
                        sealer.seal(&mut out, &m.encode())?;
                    }
                    match next {
                        Some(n) => m = n,
                        None => break,
                    }
                }
                write_in_time(&mut w, &out).await?;
            }
            m = reader.next() => {
                heard = Instant::now();
                let ev = match FromDevice::decode(&m?) {
                    Some(FromDevice::Status(status)) => Event::Status { peer: peer.into(), id, status },
                    Some(FromDevice::HidGone(which)) => Event::HidGone { peer: peer.into(), id, which },
                    Some(FromDevice::Pong(n)) => {
                        if let Some(v) = &mut visit {
                            v.answered(n, heard);
                        }
                        continue;
                    }
                    None => continue,
                };
                if events.send(ev).await.is_err() {
                    return Ok(());
                }
            }
            _ = tokio::time::sleep_until(next_ping) => {
                n = n.wrapping_add(1);
                let now = Instant::now();
                next_ping = now + if visit.is_some() { VISIT_PING } else { idle_ping(resting) };
                if let Some(v) = &mut visit {
                    v.asked(n, now);
                }
                out.clear();
                sealer.seal(&mut out, &ToDevice::Ping(n).encode())?;
                write_in_time(&mut w, &out).await?;
            }
            _ = tokio::time::sleep_until(heard + silence) => {
                return Err(std::io::Error::other("no sign of life"));
            }
        }
    }
}

/// `next` makes `m` pointless: two positions with nothing else in them.
fn supersedes(next: &ToDevice, m: &ToDevice) -> bool {
    matches!(
        (m, next),
        (
            ToDevice::Pointer { buttons: a, wheel: 0, pan: 0, .. },
            ToDevice::Pointer { buttons: b, .. },
        ) if a == b
    )
}

async fn write_in_time<W: AsyncWriteExt + Unpin>(w: &mut W, out: &[u8]) -> std::io::Result<()> {
    tokio::time::timeout(VISIT_SILENCE, w.write_all(out))
        .await
        .map_err(|_| std::io::Error::other("the device takes nothing"))?
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::channel::{Hello, Inject};

    #[test]
    fn only_private_addresses_with_a_default_route_are_the_home_network() {
        let routes = json!([
            {"dst": "default", "dev": "enp5s0"}, {"dst": "default", "dev": "wlan0"},
            {"dst": "default", "dev": "tailscale0"}, {"dst": "default", "dev": "wwan0"}
        ]);
        let one = |n: &str, a: &str| json!({"ifname": n, "addr_info": [{"local": a}]});
        let addrs = json!([
            one("enp5s0", "192.168.0.102"), one("wlan0", "192.168.0.108"),
            one("tailscale0", "100.85.137.118"), one("docker0", "172.17.0.1"),
            one("virbr0", "192.168.122.1"), one("wwan0", "200.1.2.3")
        ]);
        let got: Vec<String> = parse_home(&routes, &addrs).iter().map(|(ip, dev)| format!("{ip} {}", dev.as_deref().unwrap())).collect();
        assert_eq!(got, ["192.168.0.102 enp5s0", "192.168.0.108 wlan0"]);
        assert!(parse_home(&Value::Null, &Value::Null).is_empty());
    }

    /// The devices' keys: a byte each, which is its id too.
    pub(crate) struct Ring(std::sync::Mutex<BTreeMap<String, u8>>, watch::Sender<u64>);

    impl Ring {
        pub(crate) fn new(of: &[(&str, u8)]) -> Arc<Self> {
            let of = of.iter().map(|(p, k)| (p.to_string(), *k)).collect();
            Arc::new(Self(std::sync::Mutex::new(of), watch::channel(0).0))
        }

        fn set(&self, peer: &str, key: Option<u8>) {
            let mut of = self.0.lock().unwrap();
            match key {
                Some(k) => of.insert(peer.into(), k),
                None => of.remove(peer),
            };
            drop(of);
            self.1.send_modify(|n| *n += 1);
        }
    }

    impl Keys for Ring {
        fn key(&self, peer: &str) -> Option<(KeyId, [u8; 32])> {
            self.0.lock().unwrap().get(peer).map(|k| ([*k; 8], [*k; 32]))
        }

        fn is_current(&self, peer: &str, id: &KeyId) -> bool {
            self.key(peer).is_some_and(|(i, _)| i == *id)
        }

        fn changed(&self) -> watch::Receiver<u64> {
            self.1.subscribe()
        }
    }

    struct Bench {
        ring: Arc<Ring>,
        port: u16,
        peers: watch::Sender<BTreeSet<String>>,
        events: mpsc::Receiver<Event>,
    }

    async fn bench() -> Bench {
        let ring = Ring::new(&[("phone", 7), ("stranger", 8)]);
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (peers, prx) = watch::channel(BTreeSet::from(["phone".to_string()]));
        let (etx, events) = mpsc::channel(16);
        let opts = Options {
            keys: Some(ring.clone()),
            port,
            bind: Some("127.0.0.1".parse().unwrap()),
            announce: None,
            lumed: "/nonexistent".into(),
            online: Arc::default(),
        };
        tokio::spawn(serve(opts, prx, etx));
        Bench { ring, port, peers, events }
    }

    impl Bench {
        async fn connect(&self) -> TcpStream {
            for _ in 0..100 {
                if let Ok(s) = TcpStream::connect(("127.0.0.1", self.port)).await {
                    return s;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("nothing listens");
        }

        async fn event(&mut self) -> Event {
            tokio::time::timeout(Duration::from_secs(5), self.events.recv()).await.expect("in time").expect("open")
        }
    }

    fn hello(id: &str) -> Hello {
        Hello { device_id: id.into(), name: String::new() }
    }

    #[tokio::test]
    async fn a_paired_device_talks_and_its_end_is_told() {
        let mut b = bench().await;
        let mut s = b.connect().await;
        let keys = channel::dial(&mut s, &[7; 32], &hello("phone")).await.unwrap();
        let Event::Up { peer, id, tx } = b.event().await else { panic!() };
        assert_eq!(peer, "phone");
        let (r, mut w) = s.into_split();
        let mut reader = Reader::new(r, &keys.desktop);
        let mut sealer = Sealer::new(&keys.device);
        tx.send(ToDevice::Text("senha".into())).await.unwrap();
        assert_eq!(ToDevice::decode(&reader.next().await.unwrap()), Some(ToDevice::Text("senha".into())));
        let status = Status { width: 10, height: 20, speed: None, inject: Inject::Touch };
        let mut out = Vec::new();
        sealer.seal(&mut out, &FromDevice::Status(status).encode()).unwrap();
        w.write_all(&out).await.unwrap();
        assert!(matches!(b.event().await, Event::Status { status: s, .. } if s == status));
        // The same record again: the connection ends.
        w.write_all(&out).await.unwrap();
        assert!(matches!(b.event().await, Event::Down { id: i, .. } if i == id));
    }

    /// As `lumed` starts it: nothing listens, and no device is told anything.
    #[tokio::test]
    async fn without_a_key_of_their_own_nothing_listens() {
        assert!(Options::from_env().keys.is_none());
        {
            let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let (_peers, prx) = watch::channel(BTreeSet::from(["phone".to_string()]));
            let (etx, _events) = mpsc::channel(16);
            let bind = Some("127.0.0.1".parse().unwrap());
            let opts = Options { keys: None, port, bind, ..Options::from_env() };
            tokio::time::timeout(Duration::from_secs(1), serve(opts, prx, etx)).await.expect("over at once");
            assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
        }
    }

    /// With keys, but none of the device waited for: the same, until it has one.
    #[tokio::test]
    async fn it_listens_when_the_device_waited_for_gets_its_key() {
        let mut b = bench().await;
        drop(b.connect().await);
        b.ring.set("phone", None);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(TcpStream::connect(("127.0.0.1", b.port)).await.is_err());
        b.ring.set("phone", Some(9));
        let mut s = b.connect().await;
        channel::dial(&mut s, &[9; 32], &hello("phone")).await.unwrap();
        assert!(matches!(b.event().await, Event::Up { .. }));
    }

    #[tokio::test]
    async fn a_key_that_goes_takes_its_sessions_and_handshakes_at_once() {
        for next in [None, Some(9)] {
            let mut b = bench().await;
            let mut open = b.connect().await;
            channel::dial(&mut open, &[7; 32], &hello("phone")).await.unwrap();
            // Its end is held: without it the session is over by itself.
            let Event::Up { tx: _tx, .. } = b.event().await else { panic!() };
            let mut half = b.connect().await;
            half.write_all(channel::MAGIC).await.unwrap();
            half.read_exact(&mut [0; 5]).await.unwrap();
            let t = Instant::now();
            // Another's key: the session stays, and the one halfway only begins again.
            b.ring.set("stranger", Some(6));
            let mut buf = [0u8; 256];
            while half.read(&mut buf).await.unwrap_or(0) > 0 {}
            assert!(b.events.try_recv().is_err());
            b.ring.set("phone", next);
            assert!(matches!(b.event().await, Event::Down { .. }));
            assert!(t.elapsed() < Duration::from_millis(500), "{:?}", t.elapsed());
            while open.read(&mut buf).await.unwrap_or(0) > 0 {}
        }
    }

    #[tokio::test]
    async fn it_is_bound_to_the_interface_too() {
        let ip: IpAddr = "127.0.0.1".parse().unwrap();
        let l = bind(&(ip, Some("lo".into())), 0).unwrap();
        let to = l.local_addr().unwrap();
        let (a, b) = tokio::join!(TcpStream::connect(to), l.accept());
        assert!(a.is_ok() && b.is_ok());
        assert!(bind(&(ip, Some("lume-none".into())), 0).is_err(), "never without it");
    }

    #[tokio::test]
    async fn silence_strangers_and_the_unwanted_are_closed() {
        let mut b = bench().await;
        // Says nothing: closed about a second later.
        let mut mute = b.connect().await;
        let t = Instant::now();
        let mut buf = [0u8; 64];
        assert_eq!(mute.read(&mut buf).await.unwrap_or(0), 0);
        assert!(t.elapsed() < Duration::from_millis(1500), "{:?}", t.elapsed());
        // Another's key; its own under a name nobody waits for.
        let mut s = b.connect().await;
        assert!(channel::dial(&mut s, &[8; 32], &hello("phone")).await.is_err());
        let mut s = b.connect().await;
        let refused = channel::dial(&mut s, &[8; 32], &hello("stranger")).await.err().map(|e| e.kind());
        assert_eq!(refused, Some(std::io::ErrorKind::UnexpectedEof), "no proof for who is not waited for");
        assert!(b.events.try_recv().is_err());
        // Turned off in Settings: the connection ends and nothing listens.
        let mut s = b.connect().await;
        channel::dial(&mut s, &[7; 32], &hello("phone")).await.unwrap();
        assert!(matches!(b.event().await, Event::Up { .. }));
        b.peers.send(BTreeSet::new()).unwrap();
        assert!(matches!(b.event().await, Event::Down { .. }));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(TcpStream::connect(("127.0.0.1", b.port)).await.is_err());
    }

    #[tokio::test]
    async fn a_device_that_goes_quiet_in_a_visit_is_gone_in_about_a_second() {
        let mut b = bench().await;
        let mut s = b.connect().await;
        channel::dial(&mut s, &[7; 32], &hello("phone")).await.unwrap();
        let Event::Up { tx, .. } = b.event().await else { panic!() };
        tx.send(ToDevice::Enter).await.unwrap();
        let t = Instant::now();
        assert!(matches!(b.event().await, Event::Down { .. }));
        assert!((1000..2000).contains(&(t.elapsed().as_millis() as u64)), "{:?}", t.elapsed());
        drop(s);
    }

    #[test]
    fn only_bare_motion_is_left_out() {
        let p = |buttons, wheel| ToDevice::Pointer { x: 0.0, y: 0.0, buttons, wheel, pan: 0 };
        assert!(supersedes(&p(0, 0), &p(0, 0)));
        assert!(supersedes(&p(0, 1), &p(0, 0)));
        assert!(!supersedes(&p(1, 0), &p(0, 0)), "where the press happens");
        assert!(!supersedes(&p(0, 0), &p(0, 1)), "a wheel step is never lost");
        assert!(!supersedes(&ToDevice::Leave, &p(0, 0)));
    }
}
