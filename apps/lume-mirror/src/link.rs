//! The connection to the phone's side (`lume-connect/mirror-server`): puts it
//! there, starts it, and reaches it: by adb, or by Lume Connect, which runs
//! things there sealed ([`crate::phone`]): then straight, or by its relay. Everything on it is sealed
//! ([`crate::seal`], which says against whom).

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use flate2::{Compression, write::GzEncoder};
use futures_util::{SinkExt, StreamExt};
use ring::digest;
use tokio_tungstenite::tungstenite::Message as Frame;
use zeroize::Zeroizing;

use crate::input::Message;
use crate::phone::{Phone, Trouble, Way, adb, relay};
use crate::relay_use::{self, RelayUse};
use crate::seal::{Keys, Offer, Opener, Sealer};
use crate::session::Ask;

const SERVER: &[u8] = include_bytes!("../assets/lume-mirror-server.dex");
/// Says where the phone's side is kept (`D`), with nothing there that can be
/// read or followed by others. The shell's folder is every shell's: when
/// Shizuku runs as root it is one of root's own.
const FOLDER: &str = "umask 077; U=$(id -u); D=/data/local/tmp; \
    if [ \"$U\" = 0 ]; then D=/data/local/lume-mirror; mkdir -p $D; \
    [ ! -L $D ] && chmod 700 $D && [ \"$(stat -c %u:%a $D)\" = 0:700 ] || { echo \"$D is not ours\"; exit 0; }; fi";
/// How long the phone may take to say it listens. A cold start is half a second.
const START: Duration = Duration::from_secs(8);
/// How long to try each of its addresses.
const REACH: Duration = Duration::from_millis(900);
/// How long what we say may stay unheard before the connection is over.
const UNHEARD: Duration = Duration::from_secs(20);

/// What the phone encodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    H264,
    H265,
}

impl Codec {
    fn name(self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::H265 => "h265",
        }
    }
}

/// How it should.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Quality {
    pub codec: Codec,
    /// The longest side, in pixels.
    pub size: u32,
    pub fps: u32,
    pub mbps: u32,
}

/// Either end of a connection: a socket, or the pair to the thread of the relay.
enum Pipe {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl Pipe {
    fn try_clone(&self) -> io::Result<Pipe> {
        Ok(match self {
            Pipe::Tcp(s) => Pipe::Tcp(s.try_clone()?),
            Pipe::Unix(s) => Pipe::Unix(s.try_clone()?),
        })
    }

    fn close(&self) {
        // It may be closed already.
        let _ = match self {
            Pipe::Tcp(s) => s.shutdown(Shutdown::Both),
            Pipe::Unix(s) => s.shutdown(Shutdown::Both),
        };
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Pipe::Tcp(s) => s.read(buf),
            Pipe::Unix(s) => s.read(buf),
        }
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Pipe::Tcp(s) => s.write(buf),
            Pipe::Unix(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Pipe::Tcp(s) => s.flush(),
            Pipe::Unix(s) => s.flush(),
        }
    }
}

/// The phone's screen, as it comes.
pub struct Video(Opener<Pipe>);

/// What the phone is told.
pub struct Control {
    to: Sealer<Pipe>,
    since: Duration,
}

/// Goes on while this computer sleeps, as the phone's does.
fn clock() -> Duration {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

/// Ends the connection, whoever waits for it.
pub struct Hangup {
    pipes: Vec<Pipe>,
    /// Over the relay, heard from once what went through is written down.
    counted: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    /// Goes with it.
    _forward: Option<Forward>,
}

impl Drop for Hangup {
    fn drop(&mut self) {
        self.pipes.iter().for_each(Pipe::close);
        // The program may be about to end, and the count with it.
        if let Some(counted) = &self.counted {
            let _ = counted.recv_timeout(Duration::from_millis(400));
        }
    }
}

/// `adb forward`, taken back at the end.
struct Forward {
    serial: String,
    port: u16,
}

impl Drop for Forward {
    fn drop(&mut self) {
        let port = format!("tcp:{}", self.port);
        let _ = forward(&self.serial, &["--remove", &port]);
    }
}

/// How long adb may take to open a way to the phone, or to close it.
const FORWARDS: Duration = Duration::from_secs(5);

fn forward(serial: &str, what: &[&str]) -> Result<String, Trouble> {
    adb(Some(serial), &[&["forward"], what].concat(), FORWARDS)
}

/// Something the phone sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// Its lock covers the screen, or no longer.
    Locked(bool),
    /// The size of what comes from here on.
    Size(u32, u32),
    /// What it is written in from here on: not always what was asked for.
    Codec(Codec),
    /// The codec's own parameters.
    Config(Vec<u8>),
    Picture { key: bool, data: Vec<u8> },
    /// Its own panel.
    Panel(Panel),
    /// It is as locked as before.
    StillLocked(Refusal),
    /// Who has the phone turned this off there.
    TurnedOff,
    /// What fills its screen is an app that is not to be seen elsewhere, or no
    /// longer: its picture is black. Which one is not said.
    Guarded(bool),
}

/// Why what was to unlock the phone did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// It was typed, and the phone is locked.
    Wrong,
    /// It was not typed: the phone did not ask for it, or not for what can be
    /// typed. With the name of the window that was there instead, or none: it
    /// may be an app's, and is in no log.
    NotAsked(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Lit,
    Dark,
    /// Whoever has the phone in hand lit it, or it cannot be dark: it stays
    /// lit until it is asked for anew.
    Kept,
}

impl Video {
    pub fn next(&mut self) -> io::Result<Seen> {
        loop {
            if let Some(seen) = parse(self.0.next()?)? {
                return Ok(seen);
            }
        }
    }
}

/// Of a window there: it is shown, so only what a name is made of.
fn name(said: &[u8]) -> String {
    let of_a_name = |c: &char| c.is_ascii_alphanumeric() || " ._-/:$".contains(*c);
    String::from_utf8_lossy(said).chars().filter(of_a_name).take(200).collect()
}

/// `None` for something newer than us.
fn parse(mut message: Vec<u8>) -> io::Result<Option<Seen>> {
    const CONFIG: u64 = 1 << 63;
    const KEY: u64 = 1 << 62;
    const STATUS: u64 = 1 << 61;
    let short = || io::Error::other("a message cut short");
    let flags = u64::from_be_bytes(message.get(..8).ok_or_else(short)?.try_into().expect("8 bytes"));
    let data = message.split_off(8);
    if flags & CONFIG != 0 {
        return Ok(Some(Seen::Config(data)));
    }
    if flags & STATUS == 0 {
        return Ok(Some(Seen::Picture { key: flags & KEY != 0, data }));
    }
    let word = |i: usize| {
        let at = data.get(1 + 2 * i..3 + 2 * i).ok_or_else(short)?;
        Ok::<_, io::Error>(u32::from(u16::from_be_bytes([at[0], at[1]])))
    };
    Ok(match data.first() {
        Some(1) => Some(Seen::Locked(word(0)? != 0)),
        Some(2) => Some(Seen::Size(word(0)?.max(1), word(1)?.max(1))),
        Some(3) => Some(Seen::Codec(if word(0)? == 1 { Codec::H265 } else { Codec::H264 })),
        Some(4) => Some(Seen::Panel(match word(0)? {
            0 => Panel::Lit,
            1 => Panel::Dark,
            _ => Panel::Kept,
        })),
        Some(6) => Some(Seen::TurnedOff),
        Some(7) => Some(Seen::Guarded(word(0)? == 1)),
        Some(5) if word(0)? == 1 => Some(Seen::StillLocked(Refusal::Wrong)),
        Some(5) => Some(Seen::StillLocked(Refusal::NotAsked(name(&data[3..])))),
        _ => None,
    })
}

impl Control {
    pub fn send(&mut self, message: &Message) -> io::Result<()> {
        let at = clock().saturating_sub(self.since).as_millis();
        self.to.send(&Zeroizing::new(message.bytes(u32::try_from(at).unwrap_or(u32::MAX))))
    }
}

pub struct Link {
    pub video: Video,
    pub control: Control,
    pub hangup: Hangup,
    /// It ended because the relay's allowance did, and may be had again, lighter.
    pub spent: Arc<AtomicBool>,
}

impl Link {
    fn new(keys: &Keys, (video, control): (Pipe, Pipe), forward: Option<Forward>) -> io::Result<Link> {
        let hangup = Hangup { pipes: vec![video.try_clone()?, control.try_clone()?], counted: None, _forward: forward };
        Ok(Link {
            video: Video(Opener::new(video, keys, "video")),
            control: Control { to: Sealer::new(control, keys, "control"), since: clock() },
            hangup,
            spent: Arc::default(),
        })
    }
}

/// Starts the phone's side and connects to it.
pub fn connect(phone: &Phone, ask: &Ask) -> Result<Link, Trouble> {
    let offer = Offer::new()?;
    let from = if matches!(phone.way, Way::Adb(_)) { " from=adb" } else { "" };
    let how = format!("listen=0{from}{}", manner(ask));
    let started = start(phone, &offer, &how, ask.quality)?;
    let port = started.port.ok_or_else(|| Trouble::Failed("the phone does not listen".into()))?;
    let keys = offer.agree(&started.key)?;

    let mut forward = None;
    let addresses = match &phone.way {
        Way::Adb(serial) => {
            let to = format!("tcp:{port}");
            let local = self::forward(serial, &["tcp:0", &to])?.trim().parse()?;
            forward = Some(Forward { serial: serial.clone(), port: local });
            vec![SocketAddr::new(IpAddr::from([127, 0, 0, 1]), local)]
        }
        Way::Connect(_) => started.addresses.iter().map(|ip| SocketAddr::new(*ip, port)).collect(),
    };
    for address in addresses {
        match reach(address, &keys) {
            Ok(pipes) => {
                log::info!("{} at {address}", phone.name);
                return Ok(Link::new(&keys, pipes, forward)?);
            }
            Err(e) => log::info!("{} not at {address}: {e}", phone.name),
        }
    }
    if matches!(phone.way, Way::Adb(_)) {
        return Err(Trouble::Away);
    }
    over_relay(phone, ask)
}

/// A phone that sleeps goes on doing so, and one that was turned off is so.
fn manner(ask: &Ask) -> String {
    [(!ask.wakes, " wake=0"), (ask.again, " again=1")].into_iter().filter_map(|(is, says)| is.then_some(says)).collect()
}

/// One socket for each direction, and which one it is, as only we can say it.
fn reach(address: SocketAddr, keys: &Keys) -> io::Result<(Pipe, Pipe)> {
    let open = |what: &str| {
        let mut sock = TcpStream::connect_timeout(&address, REACH)?;
        sock.set_nodelay(true)?;
        // A phone that sleeps for good, or left the network, says nothing of it.
        rustix::net::sockopt::set_tcp_user_timeout(&sock, UNHEARD.as_millis() as u32)?;
        sock.write_all(&keys.derive(what))?;
        Ok::<_, io::Error>(Pipe::Tcp(sock))
    };
    Ok((open("open video")?, open("open control")?))
}

/// What the phone's side said when it started.
#[derive(Debug, Default, PartialEq, Eq)]
struct Started {
    key: String,
    port: Option<u16>,
    addresses: Vec<IpAddr>,
}

/// What it is, all of it: the name of its file, and what is looked at before
/// it is run.
fn server_sum() -> String {
    digest::digest(&digest::SHA256, SERVER).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Starts the server on the phone, or says it is not there. Its file has to be
/// a plain one, of the user that runs it, and byte for byte ours.
fn start_command(key: &str, how: &str, quality: Quality) -> String {
    let sum = server_sum();
    let ready = if how.starts_with("listen") { "LUME_LISTEN=" } else { "LUME_KEY=" };
    let Quality { codec, size, fps, mbps } = quality;
    format!(
        "{FOLDER}; F=$D/lume-mirror-{sum}.dex; \
         [ ! -L $F ] && [ -f $F ] && [ \"$(stat -c %u $F)\" = \"$U\" ] && \
         [ \"$(sha256sum $F | cut -d ' ' -f 1)\" = {sum} ] || {{ echo LUME_NEEDS; exit 0; }}; \
         find $D -maxdepth 1 -name 'lume-mirror.*.log' -mmin +1 -delete 2>/dev/null; \
         O=$D/lume-mirror.$$.log; rm -f $O; set -C; : >$O || exit 0; set +C; \
         CLASSPATH=$F setsid app_process / com.lume.mirror.MirrorServer key={key} {how} \
         codec={} max_size={size} max_fps={fps} bitrate={} >>$O 2>&1 </dev/null & \
         i=0; while [ $i -lt {} ]; do grep -qe {ready} -e lume-mirror-server: $O && break; \
         sleep 0.05; i=$((i+1)); done; cat $O; ip -4 -o addr show 2>/dev/null",
        codec.name(),
        mbps * 1_000_000,
        START.as_millis() / 50,
    )
}

/// Puts it there anew, over whatever has its name, and takes away those of
/// other versions. `set -C`: it is written to a file made for it, or not at all.
/// Packed: adb takes no command of 64 KiB.
fn send_command() -> String {
    let sum = server_sum();
    let mut packed = GzEncoder::new(Vec::new(), Compression::best());
    let packed = packed.write_all(SERVER).and_then(|()| packed.finish()).expect("written to memory");
    format!(
        "{FOLDER}; F=$D/lume-mirror-{sum}.dex; N=$F.$$; rm -rf $D/lume-mirror-*; set -C; \
         echo '{}' | base64 -d | gunzip >$N && chmod 400 $N && mv $N $F",
        STANDARD.encode(packed)
    )
}

/// This computer's name, for who has the phone in hand. In letters no shell reads.
fn host() -> String {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let name: String = name.trim().chars().take(64).collect();
    if name.is_empty() { name } else { format!(" host={}", URL_SAFE_NO_PAD.encode(name)) }
}

fn start(phone: &Phone, offer: &Offer, how: &str, quality: Quality) -> Result<Started, Trouble> {
    let how = format!("{how}{}", host());
    let command = start_command(&offer.public(), &how, quality);
    let patience = START + Duration::from_secs(4);
    let mut said = phone.run(&command, patience)?;
    if said.contains("LUME_NEEDS") {
        phone.run(&send_command(), Duration::from_secs(15))?;
        said = phone.run(&command, patience)?;
    }
    let started = Started::read(&said);
    if started.key.is_empty() {
        return Err(Trouble::Failed(format!("the phone's side did not start: {}", said.trim())));
    }
    Ok(started)
}

impl Started {
    fn read(said: &str) -> Started {
        let mut started = Started::default();
        let mut ways: Vec<(u8, IpAddr)> = Vec::new();
        for line in said.lines() {
            let line = line.trim();
            if let Some(key) = line.strip_prefix("LUME_KEY=") {
                started.key = key.to_string();
            } else if let Some(port) = line.strip_prefix("LUME_LISTEN=") {
                started.port = port.parse().ok();
            } else if let Some(way) = address(line) {
                ways.push(way);
            }
        }
        ways.sort_by_key(|(order, _)| *order);
        started.addresses = ways.into_iter().map(|(_, ip)| ip).collect();
        started
    }
}

/// An address of the phone in a line of `ip -o addr`, and how soon to try it:
/// the network at home before the tailnet. A mobile carrier's is of no use, and
/// one of the internet at large is not the phone.
fn address(line: &str) -> Option<(u8, IpAddr)> {
    let mut words = line.split_whitespace().skip(1);
    let device = words.next()?;
    let order = if device.starts_with("wlan") || device.starts_with("eth") || device.starts_with("swlan") {
        0
    } else if device.starts_with("tun") {
        1
    } else {
        return None;
    };
    let ip: Ipv4Addr = words.skip_while(|w| *w != "inet").nth(1)?.split('/').next()?.parse().ok()?;
    let [a, b, ..] = ip.octets();
    let is_tailnet = a == 100 && (64..128).contains(&b);
    (if order == 0 { ip.is_private() } else { is_tailnet }).then_some((order, ip.into()))
}

// ---- The relay --------------------------------------------------------------

/// Meets the phone at the relay. It gets a key of this session to come in
/// with; the relay's own token stays here.
fn over_relay(phone: &Phone, ask: &Ask) -> Result<Link, Trouble> {
    let (url, token) = relay().ok_or(Trouble::Away)?;
    let offer = Offer::new()?;
    let session = STANDARD.encode(ring_random()?).replace(['+', '/', '='], "x");
    // The month's allowance spent, the least that can still be read.
    let relay_use = RelayUse::of_the_person();
    let is_spent = relay_use.as_ref().is_some_and(|u| used(u, 0));
    let most = if is_spent { 1 } else { 5 };
    let quality = Quality { size: ask.quality.size.min(1280), mbps: ask.quality.mbps.min(most), ..ask.quality };
    let how = format!("relay='{url}' session={session}{}", manner(ask));
    let started = start(phone, &offer, &how, quality)?;
    let keys = offer.agree(&started.key)?;
    let key: String = keys.derive("relay").iter().map(|b| format!("{b:02x}")).collect();

    let join = serde_json::json!({
        "type": "stream_join", "token": token, "session": session, "peer_key": key,
        // It counts what goes through (`used`): the relay takes no other.
        "v": 2,
    });
    let (ours, theirs) = UnixStream::pair()?;
    theirs.set_nonblocking(true)?;
    let (met, meets) = std::sync::mpsc::channel();
    let spent = Arc::new(AtomicBool::new(false));
    // One that is as light as it gets goes on.
    let ends = (!is_spent).then(|| spent.clone());
    std::thread::Builder::new().name("lume-mirror-relay".into()).spawn(move || {
        #[allow(deprecated)] // The one the rest of LumeOS has.
        let provider = rustls::crypto::ring::default_provider();
        let _ = provider.install_default();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
        let ended = match rt {
            Ok(rt) => rt.block_on(carry(url, join.to_string(), theirs, &met, relay_use, ends)),
            Err(e) => Err(e.to_string()),
        };
        // Who waits hears why; who doesn't anymore has seen the pair close.
        let _ = met.send(ended);
    })?;
    meets
        .recv_timeout(Duration::from_secs(20))
        .map_err(|_| Trouble::Failed("nobody came to the relay".into()))?
        .map_err(|e| Trouble::Failed(format!("the relay: {e}")))?;
    log::info!("{} over the relay", phone.name);
    let video = Pipe::Unix(ours.try_clone()?);
    let mut link = Link::new(&keys, (video, Pipe::Unix(ours)), None)?;
    link.spent = spent;
    link.hangup.counted = Some(meets);
    Ok(link)
}

fn ring_random() -> Result<[u8; 24], Trouble> {
    use ring::rand::SecureRandom;
    let mut bytes = [0; 24];
    ring::rand::SystemRandom::new().fill(&mut bytes).map_err(|_| Trouble::Failed("no random numbers".into()))?;
    Ok(bytes)
}

/// Carries both ways between the relay and `local`, until one of them ends.
async fn carry(
    url: String,
    join: String,
    local: UnixStream,
    met: &std::sync::mpsc::Sender<Result<(), String>>,
    relay_use: Option<RelayUse>,
    ends: Option<Arc<AtomicBool>>,
) -> Result<(), String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut ws, _) = tokio_tungstenite::connect_async_with_config(&url, None, true).await.map_err(|e| e.to_string())?;
    ws.send(Frame::text(join)).await.map_err(|e| e.to_string())?;
    let until = Instant::now() + Duration::from_secs(18);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let frame = tokio::time::timeout(left, ws.next()).await.map_err(|_| "the phone did not come")?;
        match frame.ok_or("it closed")?.map_err(|e| e.to_string())? {
            Frame::Text(text) if text.contains("stream_ready") => break,
            Frame::Text(text) if text.contains("\"error\"") => return Err(text.to_string()),
            Frame::Close(_) => return Err("it closed".into()),
            _ => {}
        }
    }
    let _ = met.send(Ok(()));

    let (mut from, mut to) = tokio::net::UnixStream::from_std(local).map_err(|e| e.to_string())?.into_split();
    let (mut out, mut frames) = ws.split();
    let carried = AtomicU64::new(0);
    let relay_use = relay_use.map(Arc::new);
    let up = async {
        let mut buf = vec![0; 4096];
        while let Ok(n @ 1..) = from.read(&mut buf).await {
            carried.fetch_add(n as u64, Ordering::Relaxed);
            if out.send(Frame::binary(buf[..n].to_vec())).await.is_err() {
                break;
            }
        }
        let _ = out.close().await;
    };
    let down = async {
        while let Some(Ok(frame)) = frames.next().await {
            match frame {
                Frame::Binary(data) => {
                    carried.fetch_add(data.len() as u64, Ordering::Relaxed);
                    if to.write_all(&data).await.is_err() {
                        break;
                    }
                }
                Frame::Close(_) => break,
                _ => {}
            }
        }
    };
    let count = async {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            // Off this thread, which carries the picture: it waits for the disk. Once begun it ends.
            let more = carried.swap(0, Ordering::Relaxed);
            let Some(u) = relay_use.clone().filter(|_| more > 0) else { continue };
            let is_spent = tokio::task::spawn_blocking(move || used(&u, more)).await.unwrap_or(false);
            if let Some(ends) = ends.as_ref().filter(|_| is_spent) {
                log::info!("the relay's allowance is spent: again, lighter");
                ends.store(true, Ordering::Release);
                break;
            }
        }
    };
    tokio::select! {
        () = up => {}
        () = down => {}
        () = count => {}
    }
    if let Some(u) = &relay_use {
        used(u, carried.swap(0, Ordering::Relaxed));
    }
    Ok(())
}

/// Writes down what went over the relay, says so when a mark of the month is reached, and gives
/// whether its allowance is spent.
fn used(kept: &RelayUse, carried: u64) -> bool {
    let now = match kept.add(&relay_use::month(SystemTime::now()), carried) {
        Ok(now) => now,
        Err(e) => {
            log::warn!("the use of the relay was not written down: {e}");
            return false;
        }
    };
    let gb = now.allowance / 1_000_000_000;
    let said = match now.tell {
        Some(100) => Some((
            "Limite da internet do mês atingido",
            format!("O Sidecar e o Espelho já usaram {gb} GB pela VPS. Fora de casa, a imagem fica mais simples até o mês virar."),
        )),
        Some(_) => Some((
            "70% da internet do mês usada",
            format!("O Sidecar e o Espelho podem usar {gb} GB por mês pela VPS."),
        )),
        None => None,
    };
    if let Some((title, body)) = said {
        std::thread::spawn(move || {
            let _ = std::process::Command::new("notify-send").args(["-a", "Lume", title, &body]).status();
        });
    }
    now.spent()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    const QUALITY: Quality = Quality { codec: Codec::H264, size: 1600, fps: 60, mbps: 14 };

    fn ask(wakes: bool, again: bool) -> Ask {
        let quality = Quality { size: 1280, fps: 30, mbps: 4, ..QUALITY };
        Ask { wanted: crate::phone::Wanted::Any, how: crate::phone::Pick::Usual, quality, wakes, again }
    }

    /// adb's own words are of four hexadecimal digits, and some of them are its.
    #[test]
    fn what_puts_the_server_there_is_no_longer_than_adb_takes() {
        assert!(send_command().len() < 60_000, "{}", send_command().len());
    }

    #[test]
    fn the_phone_is_told_how_it_is_asked_for() {
        let says = |wakes, again| manner(&ask(wakes, again));
        assert_eq!([says(true, false), says(false, true), says(true, true)], ["", " wake=0 again=1", " again=1"]);
    }

    /// The commands, run by the shell there is here, on a folder that is not
    /// the phone's. What runs the server says it did.
    struct Here(std::path::PathBuf);

    impl Here {
        fn new(name: &str) -> Here {
            let dir = std::env::temp_dir().join(format!("lume-mirror-test-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir(&dir).unwrap();
            Here(dir)
        }

        fn run(&self, command: &str) -> String {
            let dir = self.0.to_str().unwrap();
            let command = command
                .replace("/data/local/tmp", dir)
                .replace("U=$(id -u);", "U=$(id -u); true;")
                .replace("[ \"$U\" = 0 ]", "false")
                .replace("setsid app_process", "echo LUME_KEY=ran LUME_LISTEN=;: app_process");
            let out = Command::new("bash").args(["-c", &command]).stdin(Stdio::null()).output().unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        }

        fn server(&self) -> std::path::PathBuf {
            self.0.join(format!("lume-mirror-{}.dex", server_sum()))
        }

        fn starts(&self) -> bool {
            let said = self.run(&start_command("KEY", "listen=0", QUALITY));
            assert_ne!(said.contains("LUME_NEEDS"), said.contains("LUME_KEY=ran"), "{said}");
            said.contains("LUME_KEY=ran")
        }
    }

    impl Drop for Here {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// With a phone, or an emulator: `LUME_PROOF_DEVICE` by Lume Connect, or
    /// `LUME_PROOF_SERIAL` by its cable. Says what comes and when, and does what
    /// it reads: `unlock SECRET`, `panel on`, `panel off`, `press home`, `end`. `LUME_PROOF_WAKES=0` does not light it.
    /// The name of what is in front, which may be an app somebody has, only with
    /// `LUME_PROOF_NAMES=1`: for an emulator.
    #[test]
    #[ignore = "needs a phone"]
    fn what_a_phone_says_while_it_is_locked_and_after() {
        use crate::input::Secret;
        use crate::phone::{Pick, Wanted, find};
        let env = |name: &str| std::env::var(name).ok();
        let wanted = match env("LUME_PROOF_SERIAL") {
            Some(serial) => Wanted::Serial(serial),
            None => Wanted::Device(env("LUME_PROOF_DEVICE").expect("LUME_PROOF_DEVICE")),
        };
        let since = Instant::now();
        let at = move || since.elapsed().as_millis();
        let phone = find(&wanted, &Pick::Usual).unwrap();
        println!("{} WAY {}", at(), if matches!(phone.way, Way::Adb(_)) { "cable" } else { "connect" });
        let wakes = env("LUME_PROOF_WAKES").as_deref() != Some("0");
        let names = env("LUME_PROOF_NAMES").as_deref() == Some("1");
        let again = env("LUME_PROOF_AGAIN").is_some();
        let Link { mut video, mut control, hangup, .. } = connect(&phone, &ask(wakes, again)).unwrap();
        println!("{} CONNECTED", at());
        std::thread::spawn(move || {
            let mut pictures = 0;
            loop {
                match video.next() {
                    Ok(Seen::Picture { .. }) if pictures > 0 => pictures += 1,
                    Ok(Seen::Picture { .. }) => {
                        pictures = 1;
                        println!("{} PICTURE", at());
                    }
                    Ok(Seen::Config(_)) => pictures = 0,
                    Ok(Seen::StillLocked(Refusal::NotAsked(_))) if !names => {
                        println!("{} StillLocked(NotAsked)", at());
                    }
                    Ok(other) => println!("{} {other:?}", at()),
                    Err(e) => {
                        println!("{} OVER {e}", at());
                        std::process::exit(0);
                    }
                }
            }
        });
        let (say, said) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lines() {
                let _ = say.send(line.unwrap());
            }
        });
        loop {
            let message = match said.recv_timeout(Duration::from_secs(10)) {
                Ok(line) => match line.split_once(' ') {
                    Some(("unlock", secret)) => Message::Unlock(Secret(secret.into())),
                    Some(("panel", on)) => Message::Panel(on == "on"),
                    Some(("press", "home")) => {
                        let [down, up] = crate::input::press(crate::input::HOME);
                        println!("{} SENT Home", at());
                        control.send(&down).unwrap();
                        up
                    }
                    _ => break,
                },
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Message::Ping,
                Err(_) => break,
            };
            if message != Message::Ping {
                println!("{} SENT {message:?}", at());
            }
            if let Err(e) = control.send(&message) {
                println!("{} UNHEARD {e}", at());
                break;
            }
        }
        drop(hangup);
    }

    /// With a phone, or an emulator, that `lumed` reaches and no cable to it.
    /// `LUME_PROOF_DEVICE` is its id in Lume Connect; `LUME_PROOF_OUT`, where to
    /// leave what came, as it came. Without that one, it is to be refused.
    #[test]
    #[ignore = "needs a phone on Lume Connect"]
    fn the_picture_comes_without_a_cable() {
        use crate::phone::{Pick, Wanted, find};
        env_logger::init();
        let id = std::env::var("LUME_PROOF_DEVICE").expect("LUME_PROOF_DEVICE");
        let found = find(&Wanted::Device(id.clone()), &Pick::Usual);
        let Some(out) = std::env::var_os("LUME_PROOF_OUT") else {
            // Away: a `lumed` that does not seal, which is said in the log.
            assert!(matches!(found, Err(Trouble::NoKey | Trouble::Away)), "{found:?}");
            println!("REFUSED {found:?}");
            return;
        };
        let phone = found.unwrap();
        assert_eq!(phone.way, Way::Connect(id));
        let since = Instant::now();
        let Link { mut video, control: _control, hangup, spent } = connect(&phone, &ask(true, false)).unwrap();
        println!("CONNECTED after {} ms", since.elapsed().as_millis());
        let connected = Instant::now();
        // Nothing may wait for ever.
        let hangup = Arc::new(std::sync::Mutex::new(Some(hangup)));
        let late = hangup.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(20));
            late.lock().unwrap().take();
        });
        let (mut all, mut pictures, mut keys, mut size) = (Vec::new(), 0, 0, None);
        // To see the relay's allowance run out, more of them are asked for.
        let wanted = std::env::var("LUME_PROOF_PICTURES").map_or(30, |n| n.parse().unwrap());
        while pictures < wanted {
            match video.next() {
                Ok(Seen::Size(width, height)) => size = Some((width, height)),
                Ok(Seen::Config(data)) => all.extend(data),
                Ok(Seen::Picture { key, data }) => {
                    if pictures == 0 {
                        println!("FIRST after {} ms", since.elapsed().as_millis());
                    }
                    pictures += 1;
                    keys += u32::from(key);
                    all.extend(data);
                }
                Ok(other) => println!("{other:?}"),
                Err(e) => {
                    println!("over: {e}");
                    break;
                }
            }
        }
        println!("PICTURES {pictures}, of them whole {keys}, {size:?}, {} bytes", all.len());
        hangup.lock().unwrap().take();
        println!("SPENT {} {} ms", spent.load(Ordering::Acquire), connected.elapsed().as_millis());
        std::fs::write(out, all).unwrap();
        assert!(keys > 0 && size.is_some());
    }

    #[test]
    fn what_was_in_the_way_of_the_lock_is_named() {
        let status = |words: &[u8]| parse([&(1u64 << 61).to_be_bytes()[..], words].concat()).unwrap();
        assert_eq!(status(&[5, 0, 1]), Some(Seen::StillLocked(Refusal::Wrong)));
        assert_eq!([[7, 0, 1], [7, 0, 0]].map(|s| status(&s)), [true, false].map(|is| Some(Seen::Guarded(is))));
        let not_asked = |name: &str| Some(Seen::StillLocked(Refusal::NotAsked(name.into())));
        assert_eq!(status(&[5, 0, 2]), not_asked(""));
        assert_eq!(status(b"\x05\0\x02Sub Keyguard\n\xff"), not_asked("Sub Keyguard"));
        assert!(parse([&(1u64 << 61).to_be_bytes()[..], &[5, 0]].concat()).is_err());
    }

    #[test]
    fn only_our_own_server_is_run() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let here = Here::new("run");
        assert!(!here.starts());
        here.run(&send_command());
        assert!(here.starts());
        let file = here.server();
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o400);

        // Another one with its name, even as long.
        let mut other = SERVER.to_vec();
        other[100] ^= 1;
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, &other).unwrap();
        assert!(!here.starts());
        // The right one, but where somebody else may change it.
        let elsewhere = here.0.join("elsewhere");
        std::fs::write(&elsewhere, SERVER).unwrap();
        std::fs::remove_file(&file).unwrap();
        symlink(&elsewhere, &file).unwrap();
        assert!(!here.starts());

        // Sent again, in its place: what the link leads to is let be.
        std::fs::write(&elsewhere, "theirs").unwrap();
        here.run(&send_command());
        assert!(here.starts() && !file.is_symlink());
        assert_eq!(std::fs::read(&elsewhere).unwrap(), b"theirs");
        // Nor into a folder of that name.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(!here.starts());
        here.run(&send_command());
        assert!(here.starts() && file.is_file());
    }

    #[test]
    fn the_servers_sum_is_the_one_written_beside_it() {
        assert!(include_str!("../assets/README.md").contains(&server_sum()));
    }

    #[test]
    fn the_start_is_read_whatever_else_is_printed() {
        let said = "WARNING: linker\nLUME_KEY=BAbc=\nLUME_LISTEN=40123\n\
            1: lo    inet 127.0.0.1/8 scope host lo\n\
            20: rmnet1    inet 10.1.2.3/30 scope global rmnet1\n\
            31: tun0    inet 100.77.1.2/32 scope global tun0\n\
            32: tun1    inet 10.8.0.2/24 scope global tun1\n\
            41: wlan1    inet 203.0.113.9/24 scope global wlan1\n\
            42: wlan0    inet 192.168.0.7/24 brd 192.168.0.255 scope global wlan0\n";
        let started = Started::read(said);
        assert_eq!((started.key.as_str(), started.port), ("BAbc=", Some(40123)));
        let expected: [IpAddr; 2] = ["192.168.0.7".parse().unwrap(), "100.77.1.2".parse().unwrap()];
        assert_eq!(started.addresses, expected);
        assert_eq!(Started::read("LUME_NEEDS"), Started::default());
    }

    #[test]
    fn what_the_phone_says_is_read() {
        let message = |flags: u64, data: &[u8]| [&flags.to_be_bytes(), data].concat();
        let read = |flags, data: &[u8]| parse(message(flags, data)).unwrap();
        assert_eq!(read(1 << 63 | 5, b"sps"), Some(Seen::Config(b"sps".to_vec())));
        assert_eq!(read(1 << 62 | 5, b"idr"), Some(Seen::Picture { key: true, data: b"idr".to_vec() }));
        assert_eq!(read(5, b"p"), Some(Seen::Picture { key: false, data: b"p".to_vec() }));
        assert_eq!(read(1 << 61, &[1, 0, 1]), Some(Seen::Locked(true)));
        assert_eq!(read(1 << 61, &[2, 2, 0xe8, 6, 0x40]), Some(Seen::Size(744, 1600)));
        assert_eq!(read(1 << 61, &[3, 0, 0]), Some(Seen::Codec(Codec::H264)));
        assert_eq!(read(1 << 61, &[3, 0, 1]), Some(Seen::Codec(Codec::H265)));
        for (word, panel) in [(0, Panel::Lit), (1, Panel::Dark), (2, Panel::Kept)] {
            assert_eq!(read(1 << 61, &[4, 0, word]), Some(Seen::Panel(panel)));
        }
        // From a newer phone's side.
        assert_eq!(read(1 << 61, &[9, 1]), None);
        assert!(parse(vec![0; 7]).is_err());
        assert!(parse(message(1 << 61, &[2, 2])).is_err());
    }
}
