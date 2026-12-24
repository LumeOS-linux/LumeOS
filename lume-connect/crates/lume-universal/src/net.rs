//! Where the paired devices dial for Universal Control without the cable, and the connections
//! they make ([`crate::channel`]).
//!
//! It listens only while the configuration has a device to wait for, only on the home network's
//! own addresses (the private ones of the interfaces with a default route: never every
//! interface, never a container's or a VPN's) and what comes in by that interface, and tells each of those devices where, over the
//! Lume Connect bus. A connection that has not proved the pairing within [`HANDSHAKE_WAIT`] is
//! closed, and so is one of a device that is not waited for.
//!
//! With Bluetooth turned on, the same channel comes by it too ([`crate::rfcomm`]).
//!
//! A device that takes them gets its positions in datagrams too ([`crate::motion`]): sent from
//! here to the port it names on the channel, so nothing more listens on this side.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream, UdpSocket, UnixStream};
use tokio::process::Command;
use tokio::sync::{Notify, Semaphore, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::channel::{self, FromDevice, Reader, Sealer, Status, ToDevice, Which};
use crate::motion::Motion;
use crate::rfcomm::{self, Dialled};
use crate::rtt::Rtts;

pub const DEFAULT_PORT: u16 = 4786;
/// Topic of the Lume Connect bus that tells a device where this listens.
pub const HOSTS_TOPIC: &str = "universal_hosts";
/// 2: proved with the key of the pair, no more with the token.
pub const PROTOCOL: u32 = 2;
const HANDSHAKE_WAIT: Duration = Duration::from_secs(1);
/// By Bluetooth: a radio that was asleep takes its time.
const HANDSHAKE_WAIT_BLUETOOTH: Duration = Duration::from_secs(5);
/// Connections still proving themselves at once; more are closed.
const MAX_PENDING: usize = 8;
/// Messages waiting for a device, motion apart. A device further behind than that is not there
/// any more.
const QUEUE: usize = 256;
/// During a visit the device is asked for a sign of life this often, and gone after this long
/// without one: the pointer comes back to the desktop. On a bad Wi-Fi a second without one is
/// nothing: the app lets go of what is held before that.
pub(crate) const VISIT_PING: Duration = Duration::from_millis(250);
const VISIT_SILENCE: Duration = Duration::from_secs(4);
/// The channel took nothing for this long, whatever the datagrams say.
const STUCK: Duration = Duration::from_secs(10);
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
    /// On this computer's Tailscale address too (`LUME_UNIVERSAL_NET_TAILNET=1`; off unless the
    /// person said so): from another network, only by it, and with the same key.
    pub tailnet: bool,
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
            .field("tailnet", &self.tailnet)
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
            tailnet: var("LUME_UNIVERSAL_NET_TAILNET").is_some_and(|v| v == "1"),
            lumed: var("LUME_SOCKET")
                .map(PathBuf::from)
                .or_else(|| var("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("lume-connect.sock")))
                .unwrap_or_default(),
            online: Arc::default(),
        }
    }
}

/// What a channel goes by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Wifi,
    Bluetooth,
}

impl By {
    pub fn name(self) -> &'static str {
        match self {
            By::Wifi => "wifi",
            By::Bluetooth => "bluetooth",
        }
    }
}

#[derive(Debug)]
pub enum Event {
    /// Device `peer` (its pairing id) proved itself on connection `id`.
    Up { peer: String, id: u64, by: By, tx: mpsc::Sender<ToDevice> },
    Status { peer: String, id: u64, status: Status },
    HidGone { peer: String, id: u64, which: Which },
    Down { peer: String, id: u64 },
}

/// Listens for the devices named on `peers`, until every receiver of `events` is gone. By
/// Bluetooth too while `bluetooth` says so.
pub async fn serve(
    opts: Options,
    mut peers: watch::Receiver<BTreeSet<String>>,
    mut bluetooth: watch::Receiver<bool>,
    events: mpsc::Sender<Event>,
) {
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
    let (radio_tx, mut radio) = watch::channel(BTreeSet::<String>::new());
    let mut air: Option<JoinHandle<()>> = None;
    let mut told: (BTreeSet<String>, BTreeSet<IpAddr>, BTreeSet<String>) = Default::default();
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
            addresses(opts.tailnet).await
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
        if *bluetooth.borrow_and_update() && !wanted.is_empty() {
            if air.as_ref().is_none_or(JoinHandle::is_finished) {
                air = Some(tokio::spawn(by_bluetooth(radio_tx.clone(), shared.clone())));
            }
        } else if let Some(t) = air.take() {
            // With it goes its place on the bus, and with that the service.
            t.abort();
            let _ = t.await;
            radio_tx.send_replace(BTreeSet::new());
        }
        let now = (wanted, open.keys().map(|p| p.0).collect::<BTreeSet<_>>(), radio.borrow_and_update().clone());
        if now != told {
            // Devices no longer waited for are told that nothing listens.
            let gone: Vec<String> = told.0.difference(&now.0).cloned().collect();
            let mut say: Vec<(String, Value)> = gone.into_iter().map(|p| (p, payload(&BTreeSet::new(), &BTreeSet::new(), opts.port))).collect();
            let say_at = match opts.announce {
                Some(ip) if !now.1.is_empty() => BTreeSet::from([ip]),
                _ => now.1.clone(),
            };
            say.extend(now.0.iter().map(|p| (p.clone(), payload(&say_at, &now.2, opts.port))));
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
            Ok(()) = bluetooth.changed() => {}
            Ok(()) = radio.changed() => {}
            _ = events.closed() => break,
            Some(()) = net_rx.recv() => {
                // An address change comes as several lines.
                tokio::time::sleep(Duration::from_millis(500)).await;
                let _ = net_rx.try_recv();
            }
            _ = again => {}
        }
    }
    for t in open.into_values().chain(watcher).chain(teller).chain(air) {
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

fn payload(ips: &BTreeSet<IpAddr>, radio: &BTreeSet<String>, port: u16) -> Value {
    let ips: Vec<String> = ips.iter().map(IpAddr::to_string).collect();
    let mut v = json!({ "host_ips": ips, "port": port, "protocol": PROTOCOL });
    if !radio.is_empty() {
        v["bluetooth"] = json!(radio);
    }
    v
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

/// The private IPv4 addresses of the interfaces that have a default route, and Tailscale's if
/// that is wanted.
async fn addresses(tailnet: bool) -> BTreeSet<Place> {
    let ip = |args: &'static [&'static str]| async move {
        let out = Command::new("ip").args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().await.ok()?;
        serde_json::from_slice::<Value>(&out.stdout).ok()
    };
    let (routes, addrs) = tokio::join!(
        ip(&["-4", "-j", "route", "show", "default"]),
        ip(&["-4", "-j", "addr", "show", "scope", "global"])
    );
    let addrs = addrs.unwrap_or_default();
    let mut all = parse_home(&routes.unwrap_or_default(), &addrs);
    if tailnet {
        all.extend(parse_tailnet(&addrs));
    }
    all
}

/// Its interface's alone, and only an address of its range (100.64.0.0/10).
fn parse_tailnet(addrs: &Value) -> BTreeSet<Place> {
    const DEV: &str = "tailscale0";
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    list(addrs)
        .iter()
        .filter(|a| a["ifname"] == DEV)
        .flat_map(|a| list(&a["addr_info"]))
        .filter_map(|i| i["local"].as_str()?.parse::<Ipv4Addr>().ok())
        .filter(|ip| ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64)
        .map(|ip| (IpAddr::V4(ip), Some(DEV.to_string())))
        .collect()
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
                        if let Err(why) = connection(Line::Tcp(s), &addr.to_string(), &shared).await {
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

/// The same by Bluetooth, while it is on.
async fn by_bluetooth(addresses: watch::Sender<BTreeSet<String>>, shared: Arc<Shared>) {
    let (tx, mut rx) = mpsc::channel::<Dialled>(MAX_PENDING);
    let mut conns = tokio::task::JoinSet::new();
    let offer = rfcomm::serve(tx, addresses);
    tokio::pin!(offer);
    loop {
        tokio::select! {
            () = &mut offer => return,
            Some(d) = rx.recv() => {
                let shared = shared.clone();
                conns.spawn(async move {
                    let r = match Line::bluetooth(d.fd) {
                        Ok(s) => connection(s, &d.from, &shared).await,
                        Err(e) => Err(e.to_string()),
                    };
                    if let Err(why) = r {
                        debug!(addr = d.from, why, "Universal Control connection refused");
                    }
                });
            }
            Some(_) = conns.join_next() => {}
        }
    }
}

/// What a channel goes by, each a stream that is asked without waiting.
enum Line {
    Tcp(TcpStream),
    /// An RFCOMM socket: read, written and waited for like any stream.
    Bluetooth(UnixStream),
}

impl Line {
    fn bluetooth(fd: OwnedFd) -> std::io::Result<Self> {
        let s = std::os::unix::net::UnixStream::from(fd);
        s.set_nonblocking(true)?;
        // As [`keep_little`]: what waits is to wait here.
        static LITTLE: libc::c_int = 2048;
        // SAFETY: a valid socket and a c_int of its size; a failure only means what it was before.
        unsafe {
            libc::setsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_SNDBUF,
                (&raw const LITTLE).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
        Ok(Line::Bluetooth(UnixStream::from_std(s)?))
    }

    fn by(&self) -> By {
        match self {
            Line::Tcp(_) => By::Wifi,
            Line::Bluetooth(_) => By::Bluetooth,
        }
    }

    fn try_write(&self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Line::Tcp(s) => s.try_write(b),
            Line::Bluetooth(s) => s.try_write(b),
        }
    }

    fn try_read(&self, b: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Line::Tcp(s) => s.try_read(b),
            Line::Bluetooth(s) => s.try_read(b),
        }
    }

    async fn writable(&self) -> std::io::Result<()> {
        match self {
            Line::Tcp(s) => s.writable().await,
            Line::Bluetooth(s) => s.writable().await,
        }
    }

    fn poll_read_ready(&self, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self {
            Line::Tcp(s) => s.poll_read_ready(cx),
            Line::Bluetooth(s) => s.poll_read_ready(cx),
        }
    }

    fn poll_write_ready(&self, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self {
            Line::Tcp(s) => s.poll_write_ready(cx),
            Line::Bluetooth(s) => s.poll_write_ready(cx),
        }
    }
}

/// The two halves of a [`Line`], for the handshake and for reading beside [`Outbox`].
struct Halves<'a>(&'a Line);

impl tokio::io::AsyncRead for Halves<'_> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut tokio::io::ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        loop {
            std::task::ready!(self.0.poll_read_ready(cx))?;
            match self.0.try_read(buf.initialize_unfilled()) {
                Ok(n) => {
                    buf.advance(n);
                    return Poll::Ready(Ok(()));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }
}

impl tokio::io::AsyncWrite for Halves<'_> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<std::io::Result<usize>> {
        loop {
            std::task::ready!(self.0.poll_write_ready(cx))?;
            match self.0.try_write(b) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                r => return Poll::Ready(r),
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

async fn connection(s: Line, addr: &str, shared: &Shared) -> Result<(), String> {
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
        let wait = if s.by() == By::Bluetooth { HANDSHAKE_WAIT_BLUETOOTH } else { HANDSHAKE_WAIT };
        tokio::time::timeout(wait, channel::accept(&mut Halves(&s), key_of))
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
    let by = s.by();
    if let Line::Tcp(s) = &s {
        let _ = s.set_nodelay(true);
        set_tos(s);
        keep_little(s);
    }
    let id = shared.next.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel(QUEUE);
    info!(%peer, addr, by = by.name(), id, "device on the sealed channel");
    let up = Event::Up { peer: peer.clone(), id, by, tx };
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

/// Beside the channel, to where the device takes datagrams: out by the same address and
/// interface. Nothing listens here for it: what comes back comes from there alone.
fn datagrams(s: &TcpStream, port: u16) -> std::io::Result<UdpSocket> {
    let u = std::net::UdpSocket::bind(SocketAddr::new(s.local_addr()?.ip(), 0))?;
    let mut dev = [0u8; libc::IFNAMSIZ];
    let mut len = dev.len() as libc::socklen_t;
    // SAFETY: valid sockets, and a buffer with its size; a failure leaves the route to choose.
    unsafe {
        let got = libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_BINDTODEVICE, dev.as_mut_ptr().cast(), &raw mut len);
        if got == 0 && len > 1 {
            libc::setsockopt(u.as_raw_fd(), libc::SOL_SOCKET, libc::SO_BINDTODEVICE, dev.as_ptr().cast(), len);
        }
        let size = size_of::<libc::c_int>() as libc::socklen_t;
        libc::setsockopt(u.as_raw_fd(), libc::IPPROTO_IP, libc::IP_TOS, (&raw const TOS).cast(), size);
    }
    u.connect(SocketAddr::new(s.peer_addr()?.ip(), port))?;
    u.set_nonblocking(true)?;
    UdpSocket::from_std(u)
}

/// What is not sent yet stays here, where of many positions only the last goes: not in the
/// kernel, behind a packet that was lost.
fn keep_little(s: &TcpStream) {
    static LITTLE: libc::c_int = 256;
    // SAFETY: a valid socket and a c_int of its size; a failure only means what it was before.
    unsafe {
        libc::setsockopt(
            s.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_NOTSENT_LOWAT,
            (&raw const LITTLE).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
}

/// What the channel has not taken yet.
struct Outbox<'a> {
    sealer: Sealer,
    s: &'a Line,
    buf: Vec<u8>,
    since: Instant,
}

impl Outbox<'_> {
    fn push(&mut self, m: &[u8]) -> std::io::Result<()> {
        if self.buf.is_empty() {
            self.since = Instant::now();
        }
        self.sealer.seal(&mut self.buf, m)?;
        self.go()
    }

    /// As much as goes without waiting.
    fn go(&mut self) -> std::io::Result<()> {
        while !self.buf.is_empty() {
            match self.s.try_write(&self.buf) {
                Ok(n) => {
                    self.buf.drain(..n);
                    self.since = Instant::now();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn free(&self) -> bool {
        self.buf.is_empty()
    }

    async fn room(&self) -> std::io::Result<()> {
        if self.free() { std::future::pending().await } else { self.s.writable().await }
    }
}

/// Both ways until something ends it.
async fn talk(
    s: Line,
    keys: &channel::Keys,
    mut rx: mpsc::Receiver<ToDevice>,
    peer: &str,
    id: u64,
    events: &mpsc::Sender<Event>,
) -> std::io::Result<()> {
    let mut reader = Reader::new(Halves(&s), &keys.device);
    let mut out = Outbox { sealer: Sealer::new(&keys.desktop), s: &s, buf: Vec::new(), since: Instant::now() };
    // For a device that takes no datagrams, while the channel takes nothing.
    let mut pending: VecDeque<ToDevice> = VecDeque::new();
    let mut motion: Option<(Motion, Option<UdpSocket>)> = None;
    let mut resting = false;
    let idle_ping = |resting| if resting { REST_PING } else { IDLE_PING };
    // Of the visit under way.
    let mut visit: Option<Rtts> = None;
    let mut heard = Instant::now();
    let mut next_ping = Instant::now() + IDLE_PING;
    let mut n = 0u32;
    let mut answer = [0u8; 256];
    loop {
        let silence = match (&visit, resting) {
            (Some(_), _) => VISIT_SILENCE,
            (_, true) => REST_SILENCE,
            _ => IDLE_SILENCE,
        };
        let due = motion.as_ref().and_then(|(m, _)| m.due());
        tokio::select! {
            m = rx.recv() => {
                let Some(m) = m else { return Ok(()) };
                match m {
                    ToDevice::Enter => {
                        visit = Some(Rtts::new(peer, s.by().name()));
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
                if let Some((motion, _)) = &mut motion {
                    if let Some(step) = motion.take(m) {
                        out.push(&step)?;
                    }
                    if motion.waiting() > QUEUE {
                        return Err(std::io::Error::other("the device takes nothing"));
                    }
                } else {
                    queue(&mut pending, m);
                    if pending.len() > QUEUE {
                        return Err(std::io::Error::other("the device takes nothing"));
                    }
                }
            }
            r = out.room() => {
                r?;
                out.go()?;
            }
            () = until(due) => {
                let Some((motion, sock)) = &mut motion else { continue };
                let (d, by_channel) = motion.datagram(Instant::now(), out.free())?;
                // One that cannot go is one lost.
                if let Some(sock) = sock {
                    let _ = sock.try_send(&d);
                }
                if let Some(m) = by_channel {
                    out.push(&m)?;
                }
            }
            r = heard_of(&motion, &mut answer) => {
                let (Ok(len), Some((motion, _))) = (r, &mut motion) else {
                    // Nobody there (yet), says the network.
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    continue;
                };
                let now = Instant::now();
                if let Some(a) = motion.answered(&mut answer[..len], now) {
                    heard = now;
                    if let (Some(v), Some(t)) = (&mut visit, a.took) {
                        v.took(t);
                    }
                }
            }
            m = reader.next() => {
                heard = Instant::now();
                let ev = match FromDevice::decode(&m?) {
                    Some(FromDevice::Status(status)) => Event::Status { peer: peer.into(), id, status },
                    Some(FromDevice::HidGone(which)) => Event::HidGone { peer: peer.into(), id, which },
                    Some(FromDevice::Pong(n)) => {
                        if let Some(v) = &mut visit
                            && !motion.as_ref().is_some_and(|(m, _)| m.works(heard))
                        {
                            v.answered(n, heard);
                        }
                        continue;
                    }
                    Some(FromDevice::Motion(port)) => {
                        // Once: the steps are counted from the start of the connection. By
                        // Bluetooth there is no such way.
                        if let (None, Line::Tcp(tcp)) = (&motion, &s) {
                            let sock = datagrams(tcp, port).inspect_err(|e| warn!(peer, error = %e, "no datagrams to the device")).ok();
                            debug!(peer, port, "the device takes datagrams");
                            let mut m = Motion::new(keys, heard);
                            for old in pending.drain(..) {
                                if let Some(step) = m.take(old) {
                                    out.push(&step)?;
                                }
                            }
                            if visit.is_some() {
                                m.visiting();
                            }
                            motion = Some((m, sock));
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
                // Behind others that did not go it would say nothing of the device.
                if out.free() {
                    if let Some(v) = &mut visit {
                        v.asked(n, now);
                    }
                    out.push(&ToDevice::Ping(n).encode())?;
                }
            }
            _ = tokio::time::sleep_until(heard + silence) => {
                return Err(std::io::Error::other("no sign of life"));
            }
        }
        while out.free()
            && let Some(m) = pending.pop_front()
        {
            out.push(&m.encode())?;
        }
        if !out.free() && out.since.elapsed() > STUCK {
            return Err(std::io::Error::other("the device takes nothing"));
        }
    }
}

async fn until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

async fn heard_of(motion: &Option<(Motion, Option<UdpSocket>)>, buf: &mut [u8]) -> std::io::Result<usize> {
    match motion {
        Some((_, Some(s))) => s.recv(buf).await,
        _ => std::future::pending().await,
    }
}

/// `m` after what waits: of positions alone only the last stays, and of motion the sum.
fn queue(pending: &mut VecDeque<ToDevice>, m: ToDevice) {
    match (pending.back_mut(), &m) {
        (
            Some(ToDevice::Pointer { x, y, buttons: a, wheel: w @ 0, pan: p @ 0 }),
            &ToDevice::Pointer { x: to_x, y: to_y, buttons: b, wheel, pan },
        ) if *a == b => (*x, *y, *w, *p) = (to_x, to_y, wheel, pan),
        (
            Some(ToDevice::Move { buttons: a, dx, dy, wheel, pan }),
            ToDevice::Move { buttons: b, dx: x, dy: y, wheel: w, pan: p },
        ) if a == b => {
            *dx += x;
            *dy += y;
            *wheel += w;
            *pan += p;
        }
        _ => pending.push_back(m),
    }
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
        assert_eq!(parse_tailnet(&addrs), BTreeSet::from([("100.85.137.118".parse().unwrap(), Some("tailscale0".into()))]));
        assert!(parse_tailnet(&json!([one("tailscale0", "8.8.8.8"), one("wlan0", "100.85.137.118")])).is_empty());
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
            tailnet: false,
            lumed: "/nonexistent".into(),
            online: Arc::default(),
        };
        tokio::spawn(serve(opts, prx, watch::channel(false).1, etx));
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
        let Event::Up { peer, id, tx, .. } = b.event().await else { panic!() };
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

    /// What BlueZ hands over is one more stream: it proves the same key, and takes a visit.
    #[tokio::test]
    async fn by_bluetooth_it_is_the_same_channel() {
        let (_peers, waited) = watch::channel(BTreeSet::from(["phone".to_string()]));
        let shared = |events| Shared {
            keys: Ring::new(&[("phone", 7), ("stranger", 8)]),
            peers: waited.clone(),
            events,
            pending: Semaphore::new(MAX_PENDING),
            next: AtomicU64::new(1),
        };
        let (etx, mut events) = mpsc::channel(16);
        let pair = || {
            let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
            a.set_nonblocking(true).unwrap();
            (UnixStream::from_std(a).unwrap(), Line::bluetooth(b.into()).unwrap())
        };
        for (who, key) in [("phone", [9; 32]), ("stranger", [8; 32])] {
            let (mut far, near) = pair();
            let sh = shared(etx.clone());
            let who_says = hello(who);
            let (_, r) = tokio::join!(channel::dial(&mut far, &key, &who_says), connection(near, "bt", &sh));
            assert!(r.is_err(), "{who}");
        }
        assert!(events.try_recv().is_err());
        let (far, near) = pair();
        let sh = shared(etx);
        let device = async {
            let mut far = far;
            let keys = channel::dial(&mut far, &[7; 32], &hello("phone")).await.unwrap();
            let Some(Event::Up { by: By::Bluetooth, tx, .. }) = events.recv().await else { panic!() };
            let mut reader = Reader::new(&mut far, &keys.desktop);
            tx.send(ToDevice::Enter).await.unwrap();
            tx.send(ToDevice::Text("senha".into())).await.unwrap();
            let mut got = Vec::new();
            while got.last() != Some(&ToDevice::Text("senha".into())) {
                got.extend(ToDevice::decode(&reader.next().await.unwrap()));
            }
            assert!(got.contains(&ToDevice::Enter), "{got:?}");
        };
        // It ends with the stream.
        let (r, ()) = tokio::join!(connection(near, "bt", &sh), device);
        assert!(r.is_ok());
        assert!(matches!(events.recv().await, Some(Event::Down { .. })));
    }

    #[test]
    fn the_bluetooth_address_is_told_only_when_there_is_one() {
        assert!(payload(&BTreeSet::new(), &BTreeSet::new(), 1).get("bluetooth").is_none());
        let radio = BTreeSet::from(["74:97:79:0A:1B:2C".to_string()]);
        assert_eq!(payload(&BTreeSet::new(), &radio, 1)["bluetooth"], json!(["74:97:79:0A:1B:2C"]));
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
            tokio::time::timeout(Duration::from_secs(1), serve(opts, prx, watch::channel(true).1, etx)).await.expect("over at once");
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
    async fn a_device_that_goes_quiet_in_a_visit_is_gone_in_a_few() {
        let mut b = bench().await;
        let mut s = b.connect().await;
        channel::dial(&mut s, &[7; 32], &hello("phone")).await.unwrap();
        let Event::Up { tx, .. } = b.event().await else { panic!() };
        tx.send(ToDevice::Enter).await.unwrap();
        let t = Instant::now();
        assert!(matches!(b.event().await, Event::Down { .. }));
        assert!((3800..4800).contains(&(t.elapsed().as_millis() as u64)), "{:?}", t.elapsed());
        drop(s);
    }

    #[test]
    fn of_motion_that_waits_only_what_counts_stays() {
        let p = |x, buttons, wheel| ToDevice::Pointer { x, y: 0.0, buttons, wheel, pan: 0 };
        let m = |dx, buttons| ToDevice::Move { buttons, dx, dy: 1, wheel: 1, pan: 0 };
        let left = |of: &[ToDevice]| {
            let mut q = VecDeque::new();
            of.iter().for_each(|m| queue(&mut q, m.clone()));
            Vec::from(q)
        };
        assert_eq!(left(&[p(1.0, 0, 0), p(2.0, 0, 0), p(3.0, 0, 1)]), [p(3.0, 0, 1)]);
        assert_eq!(left(&[p(1.0, 0, 1), p(2.0, 0, 0)]).len(), 2, "a wheel step is never lost");
        assert_eq!(left(&[p(1.0, 0, 0), p(1.0, 1, 0)]).len(), 2, "where the press happens");
        assert_eq!(left(&[m(3, 0), m(4, 0)]), [ToDevice::Move { buttons: 0, dx: 7, dy: 2, wheel: 2, pan: 0 }]);
        assert_eq!(left(&[m(3, 0), m(4, 1)]).len(), 2);
        assert_eq!(left(&[p(1.0, 0, 0), ToDevice::Leave, p(1.0, 0, 0)]).len(), 3);
    }

    /// The app on a real socket: says where it takes datagrams, and answers them.
    pub(crate) struct Phone {
        pub taker: crate::motion::tests::Taker,
        r: Reader<tokio::net::tcp::OwnedReadHalf>,
        w: tokio::net::tcp::OwnedWriteHalf,
        sealer: Sealer,
        udp: UdpSocket,
        /// Answers to nothing that comes by it.
        pub deaf: bool,
    }

    impl Phone {
        async fn new(mut s: TcpStream, key: u8) -> Self {
            let keys = channel::dial(&mut s, &[key; 32], &hello("phone")).await.unwrap();
            let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            s.set_nodelay(true).unwrap();
            let (r, w) = s.into_split();
            let taker = crate::motion::tests::Taker::new(&keys);
            let mut p = Self { taker, r: Reader::new(r, &keys.desktop), w, sealer: Sealer::new(&keys.device), udp, deaf: false };
            p.say(FromDevice::Motion(p.udp.local_addr().unwrap().port())).await;
            p
        }

        async fn say(&mut self, m: FromDevice) {
            let mut out = Vec::new();
            self.sealer.seal(&mut out, &m.encode()).unwrap();
            self.w.write_all(&out).await.unwrap();
        }

        /// One thing more that came, by either way.
        async fn next(&mut self) -> bool {
            let mut d = [0u8; 2048];
            tokio::select! {
                m = self.r.next() => {
                    let Ok(m) = m else { return false };
                    match m[0] {
                        0x0b => self.taker.step(&m[1..]),
                        0x0c => self.taker.place(&m[1..]),
                        0x09 => self.say(FromDevice::Pong(u32::from_le_bytes(m[1..].try_into().unwrap()))).await,
                        _ => {}
                    }
                }
                r = self.udp.recv_from(&mut d) => {
                    let (n, from) = r.unwrap();
                    if !self.deaf && let Some(a) = self.taker.datagram(&d[..n]) {
                        self.udp.send_to(&a, from).await.unwrap();
                    }
                }
            }
            true
        }
    }

    fn mv(dx: i32) -> ToDevice {
        ToDevice::Move { buttons: 0, dx, dy: 0, wheel: 0, pan: 0 }
    }

    #[tokio::test]
    async fn motion_gets_there_with_the_datagrams_and_without_them() {
        for deaf in [false, true] {
            let mut b = bench().await;
            let s = b.connect().await;
            let phone = Phone::new(s, 7);
            let (mut phone, up) = tokio::join!(phone, b.event());
            phone.deaf = deaf;
            let Event::Up { tx, .. } = up else { panic!() };
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.send(ToDevice::Enter).await.unwrap();
            for _ in 0..50 {
                tx.send(mv(3)).await.unwrap();
            }
            tx.send(ToDevice::Press { buttons: 1, lines: "press\n".into() }).await.unwrap();
            tx.send(ToDevice::Text("a".into())).await.unwrap();
            let there = async {
                while phone.taker.steps.len() < 3 || phone.taker.place.0 != 150 {
                    assert!(phone.next().await);
                }
            };
            tokio::time::timeout(Duration::from_secs(3), there).await.expect("in time");
            let kinds: Vec<u8> = phone.taker.steps.iter().map(|s| s[0]).collect();
            assert_eq!(kinds, [0x01, 0x07, 0x04], "deaf {deaf}");
        }
    }

    /// `LUME_BENCH=<seconds>`, in a network of its own with a bad air (`tc netem`): how old the
    /// position on the device is, and how long a click takes, while a hand moves.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "a measurement"]
    async fn bad_air() {
        let secs: u64 = std::env::var("LUME_BENCH").unwrap().parse().unwrap();
        let mut b = bench().await;
        let mut downs = 0;
        let (mut old, mut clicks) = (Vec::<u32>::new(), Vec::<u32>::new());
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            let s = b.connect().await;
            let made = tokio::time::timeout(Duration::from_secs(3), Phone::new(s, 7)).await;
            let Ok(mut phone) = made else { continue };
            let Event::Up { tx, .. } = b.event().await else { panic!() };
            // Where it takes datagrams is known by then.
            let settle = Instant::now() + Duration::from_millis(400);
            while tokio::time::timeout_at(settle, phone.next()).await.is_ok() {}
            let start = Instant::now();
            let ms = move || start.elapsed().as_millis() as u32;
            let _ = tx.send(ToDevice::Enter).await;
            let hand = tokio::spawn(async move {
                let mut at = 0u32;
                let mut tick = tokio::time::interval(Duration::from_millis(4));
                let mut pressed = Vec::new();
                while Instant::now() < end {
                    tick.tick().await;
                    let now = ms();
                    // The way says when: a step of 1 is a millisecond.
                    if tx.try_send(mv((now - at) as i32)).is_err() {
                        break;
                    }
                    at = now;
                    if now / 500 > pressed.len() as u32 {
                        pressed.push(now);
                        let _ = tx.try_send(ToDevice::Text("x".into()));
                    }
                }
                pressed
            });
            let mut seen = Vec::new();
            let mut look = tokio::time::interval(Duration::from_millis(5));
            while Instant::now() < end {
                tokio::select! {
                    more = phone.next() => {
                        if !more { break }
                        while phone.taker.steps.len() > seen.len() + 1 {
                            seen.push(ms());
                        }
                    }
                    _ = look.tick() => if ms() > 2000 { old.push(ms().saturating_sub(phone.taker.place.0 as u32)) },
                }
            }
            drop(phone);
            let pressed = hand.await.unwrap();
            clicks.extend(seen.iter().zip(&pressed).map(|(s, p)| s - p));
            if Instant::now() < end {
                downs += 1;
                while !matches!(b.event().await, Event::Down { .. }) {}
            }
        }
        for (what, mut v) in [("old", old), ("click", clicks)] {
            v.sort_unstable();
            let at = |p: usize| v[(v.len() * p / 100).min(v.len() - 1)];
            println!("BENCH {what} ms: n {} median {} p90 {} p99 {} max {}", v.len(), at(50), at(90), at(99), at(100));
        }
        println!("BENCH downs {downs}");
    }

    /// An RFCOMM socket from this address to that one: whichever service there takes the key.
    async fn dial_radio(from: [u8; 6], to: [u8; 6], key: u8) -> Option<(UnixStream, channel::Keys)> {
        use std::os::fd::FromRawFd;
        #[repr(C)]
        struct Addr {
            family: libc::sa_family_t,
            bdaddr: [u8; 6],
            channel: u8,
        }
        for channel in 1..=30 {
            let sock = tokio::task::spawn_blocking(move || {
                let addr = |mut bdaddr: [u8; 6], channel| {
                    bdaddr.reverse();
                    Addr { family: libc::AF_BLUETOOTH as _, bdaddr, channel }
                };
                let (me, there) = (addr(from, 0), addr(to, channel));
                let len = size_of::<Addr>() as libc::socklen_t;
                // SAFETY: a new socket, owned at once, and addresses that live across the calls.
                unsafe {
                    let fd = libc::socket(libc::AF_BLUETOOTH, libc::SOCK_STREAM, 3);
                    assert!(fd >= 0, "no RFCOMM here");
                    let fd = OwnedFd::from_raw_fd(fd);
                    assert_eq!(libc::bind(fd.as_raw_fd(), (&raw const me).cast(), len), 0);
                    (libc::connect(fd.as_raw_fd(), (&raw const there).cast(), len) == 0).then_some(fd)
                }
            });
            let Some(fd) = sock.await.unwrap() else { continue };
            let s = std::os::unix::net::UnixStream::from(fd);
            s.set_nonblocking(true).unwrap();
            let mut s = UnixStream::from_std(s).unwrap();
            let proved = tokio::time::timeout(Duration::from_secs(3), channel::dial(&mut s, &[key; 32], &hello("phone"))).await;
            println!("BENCH channel {channel} took the call, key good: {}", matches!(proved, Ok(Ok(_))));
            if let Ok(Ok(keys)) = proved {
                return Some((s, keys));
            }
        }
        None
    }

    /// Against a BlueZ with two (virtual) radios already paired with each other, `LUME_BT` being
    /// `<ours> <the device's>`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "wants BlueZ and two radios"]
    async fn by_radio() {
        let both = std::env::var("LUME_BT").unwrap();
        let two: Vec<[u8; 6]> = both
            .split(' ')
            .map(|a| a.split(':').map(|x| u8::from_str_radix(x, 16).unwrap()).collect::<Vec<_>>().try_into().unwrap())
            .collect();
        let (ours, theirs) = (two[0], two[1]);
        let (_peers, prx) = watch::channel(BTreeSet::from(["phone".to_string()]));
        let (on, on_rx) = watch::channel(false);
        let (etx, mut events) = mpsc::channel(16);
        let opts = Options {
            keys: Some(Ring::new(&[("phone", 7)])),
            port: std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(),
            bind: Some("127.0.0.1".parse().unwrap()),
            announce: None,
            tailnet: false,
            lumed: "/nonexistent".into(),
            online: Arc::default(),
        };
        tokio::spawn(serve(opts, prx, on_rx, etx));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(dial_radio(theirs, ours, 7).await.is_none(), "off, and it answers");
        on.send(true).unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(dial_radio(theirs, ours, 9).await.is_none(), "another key, and it opens");
        let began = Instant::now();
        let (s, keys) = dial_radio(theirs, ours, 7).await.expect("on, and it does not answer");
        println!("BENCH up in {} ms", began.elapsed().as_millis());
        let Some(Event::Up { by: By::Bluetooth, tx, .. }) = events.recv().await else { panic!() };
        let mut reader = Reader::new(s, &keys.desktop);
        tx.send(ToDevice::Enter).await.unwrap();
        let start = Instant::now();
        let ms = move || start.elapsed().as_millis() as i32;
        let hand = tokio::spawn(async move {
            let (mut at, mut tick) = (0, tokio::time::interval(Duration::from_millis(4)));
            while at < 3000 {
                tick.tick().await;
                let now = ms().min(3000);
                tx.send(mv(now - at)).await.unwrap();
                if now / 300 > at / 300 {
                    tx.send(ToDevice::Text(now.to_string())).await.unwrap();
                }
                at = now;
            }
            tx
        });
        let (mut way, mut old, mut clicks) = (0, Vec::new(), Vec::new());
        while way < 3000 || clicks.len() < 10 {
            let m = tokio::time::timeout(Duration::from_secs(3), reader.next()).await.expect("in time").unwrap();
            match ToDevice::decode(&m) {
                Some(ToDevice::Text(t)) => clicks.push(ms() - t.parse::<i32>().unwrap()),
                Some(ToDevice::Move { dx, .. }) => {
                    way += dx;
                    old.push(ms() - way);
                }
                Some(ToDevice::HidLine { line, .. }) => {
                    let v: Value = serde_json::from_str(line.trim()).unwrap();
                    let b = |i: usize| v["report"][i].as_u64().unwrap() as u8;
                    way += i32::from(i16::from_le_bytes([b(1), b(2)]));
                    old.push(ms() - way);
                }
                _ => {}
            }
        }
        assert_eq!(way, 3000);
        for (what, v) in [("old", &mut old), ("click", &mut clicks)] {
            v.sort_unstable();
            println!("BENCH radio {what} ms: n {} median {} max {}", v.len(), v[v.len() / 2], v[v.len() - 1]);
        }
        let _tx = hand.await.unwrap();
        // Turned off: the visit ends, and nobody answers any more.
        on.send(false).unwrap();
        assert!(matches!(tokio::time::timeout(Duration::from_secs(3), events.recv()).await, Ok(Some(Event::Down { .. }))));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(dial_radio(theirs, ours, 7).await.is_none(), "turned off, and it answers");
        println!("BENCH radio all good");
    }
}
