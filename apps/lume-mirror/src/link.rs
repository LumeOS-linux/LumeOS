//! The connection to the phone's side (`lume-connect/mirror-server`): puts it
//! there, starts it, and reaches it directly when it is on this network or
//! this tailnet, else by Lume Connect's relay. Everything on it is sealed
//! ([`crate::seal`]).

use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use ring::digest;
use tokio_tungstenite::tungstenite::Message as Frame;

use crate::phone::{Phone, Trouble, Way, relay};
use crate::seal::{Keys, Offer, Opener, Sealer};

const SERVER: &[u8] = include_bytes!("../assets/lume-mirror-server.dex");
const DIR: &str = "/data/local/tmp";
/// How long the phone may take to say it listens. A cold start is half a second.
const START: Duration = Duration::from_secs(8);
/// How long to try each of its addresses.
const REACH: Duration = Duration::from_millis(900);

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
pub struct Control(Sealer<Pipe>);

/// Ends the connection, whoever waits for it.
pub struct Hangup {
    pipes: Vec<Pipe>,
    /// Goes with it.
    _forward: Option<Forward>,
}

impl Drop for Hangup {
    fn drop(&mut self) {
        self.pipes.iter().for_each(Pipe::close);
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
        let _ = adb(&self.serial, &["forward", "--remove", &port]);
    }
}

fn adb(serial: &str, args: &[&str]) -> Result<String, Trouble> {
    let out = Command::new("adb").args(["-s", serial]).args(args).stdin(Stdio::null()).output()?;
    if !out.status.success() {
        return Err(Trouble::Failed(String::from_utf8_lossy(&out.stderr).trim().to_string()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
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
        _ => None,
    })
}

impl Control {
    pub fn send(&mut self, message: &[u8]) -> io::Result<()> {
        self.0.send(message)
    }
}

pub struct Link {
    pub video: Video,
    pub control: Control,
    pub hangup: Hangup,
}

impl Link {
    fn new(keys: &Keys, (video, control): (Pipe, Pipe), forward: Option<Forward>) -> io::Result<Link> {
        let hangup = Hangup { pipes: vec![video.try_clone()?, control.try_clone()?], _forward: forward };
        Ok(Link {
            video: Video(Opener::new(video, keys, "video")),
            control: Control(Sealer::new(control, keys, "control")),
            hangup,
        })
    }
}

/// Starts the phone's side and connects to it.
pub fn connect(phone: &Phone, quality: Quality) -> Result<Link, Trouble> {
    let offer = Offer::new()?;
    let started = start(phone, &offer, "listen=0", quality)?;
    let port = started.port.ok_or_else(|| Trouble::Failed("the phone does not listen".into()))?;
    let keys = offer.agree(&started.key)?;

    let mut forward = None;
    let addresses = match &phone.way {
        Way::Adb(serial) => {
            let to = format!("tcp:{port}");
            let local = adb(serial, &["forward", "tcp:0", &to])?.trim().parse()?;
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
    over_relay(phone, quality)
}

/// One socket for each direction, and which one it is, as only we can say it.
fn reach(address: SocketAddr, keys: &Keys) -> io::Result<(Pipe, Pipe)> {
    let open = |what: &str| {
        let mut sock = TcpStream::connect_timeout(&address, REACH)?;
        sock.set_nodelay(true)?;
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

/// The name says what is in it: it is only sent once, and never the wrong one.
fn server_file() -> String {
    let sum = digest::digest(&digest::SHA256, SERVER);
    let sum: String = sum.as_ref()[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("{DIR}/lume-mirror-{sum}.dex")
}

fn start(phone: &Phone, offer: &Offer, how: &str, quality: Quality) -> Result<Started, Trouble> {
    let file = server_file();
    let ready = if how.starts_with("listen") { "LUME_LISTEN=" } else { "LUME_KEY=" };
    let Quality { codec, size, fps, mbps } = quality;
    let command = format!(
        "[ -f {file} ] || {{ echo LUME_NEEDS; exit 0; }}; rm -f {DIR}/lume-mirror*.log; \
         O={DIR}/lume-mirror.$$.log; : >$O; \
         CLASSPATH={file} setsid app_process / com.lume.mirror.MirrorServer key={} {how} \
         codec={} max_size={size} max_fps={fps} bitrate={} >$O 2>&1 </dev/null & \
         i=0; while [ $i -lt {} ]; do grep -qe {ready} -e lume-mirror-server: $O && break; \
         sleep 0.05; i=$((i+1)); done; cat $O; ip -4 -o addr show 2>/dev/null",
        offer.public(),
        codec.name(),
        mbps * 1_000_000,
        START.as_millis() / 50,
    );
    let patience = START + Duration::from_secs(4);
    let mut said = phone.run(&command, patience)?;
    if said.contains("LUME_NEEDS") {
        send_server(phone, &file)?;
        said = phone.run(&command, patience)?;
    }
    let started = Started::read(&said);
    if started.key.is_empty() {
        return Err(Trouble::Failed(format!("the phone's side did not start: {}", said.trim())));
    }
    Ok(started)
}

/// Puts the phone's side where only the shell user can write, and takes away
/// those of other versions.
fn send_server(phone: &Phone, file: &str) -> Result<(), Trouble> {
    let command = format!(
        "rm -f {DIR}/lume-mirror-*; echo '{}' | base64 -d >{file}.new && chmod 444 {file}.new && mv {file}.new {file}",
        STANDARD.encode(SERVER)
    );
    phone.run(&command, Duration::from_secs(15)).map(|_| ())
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
/// the network at home before the tailnet. A mobile carrier's is of no use.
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
    let ip = words.skip_while(|w| *w != "inet").nth(1)?.split('/').next()?.parse().ok()?;
    Some((order, ip))
}

// ---- The relay --------------------------------------------------------------

/// Meets the phone at the relay. It gets a key of this session to come in
/// with; the relay's own token stays here.
fn over_relay(phone: &Phone, quality: Quality) -> Result<Link, Trouble> {
    let (url, token) = relay().ok_or(Trouble::Away)?;
    let offer = Offer::new()?;
    let session = STANDARD.encode(ring_random()?).replace(['+', '/', '='], "x");
    let quality = Quality { size: quality.size.min(1280), mbps: quality.mbps.min(5), ..quality };
    let how = format!("relay='{url}' session={session}");
    let started = start(phone, &offer, &how, quality)?;
    let keys = offer.agree(&started.key)?;
    let key: String = keys.derive("relay").iter().map(|b| format!("{b:02x}")).collect();

    let join = serde_json::json!({
        "type": "stream_join", "token": token, "session": session, "peer_key": key,
    });
    let (ours, theirs) = UnixStream::pair()?;
    theirs.set_nonblocking(true)?;
    let (met, meets) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("lume-mirror-relay".into()).spawn(move || {
        #[allow(deprecated)] // The one the rest of LumeOS has.
        let provider = rustls::crypto::ring::default_provider();
        let _ = provider.install_default();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
        let ended = match rt {
            Ok(rt) => rt.block_on(carry(url, join.to_string(), theirs, &met)),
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
    Ok(Link::new(&keys, (video, Pipe::Unix(ours)), None)?)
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
) -> Result<(), String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut ws, _) = tokio_tungstenite::connect_async(&url).await.map_err(|e| e.to_string())?;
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
    let up = async {
        let mut buf = vec![0; 4096];
        while let Ok(n @ 1..) = from.read(&mut buf).await {
            if out.send(Frame::binary(buf[..n].to_vec())).await.is_err() {
                break;
            }
        }
        let _ = out.close().await;
    };
    let down = async {
        while let Some(Ok(frame)) = frames.next().await {
            match frame {
                Frame::Binary(data) if to.write_all(&data).await.is_err() => break,
                Frame::Close(_) => break,
                _ => {}
            }
        }
    };
    tokio::select! {
        () = up => {}
        () = down => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_is_read_whatever_else_is_printed() {
        let said = "WARNING: linker\nLUME_KEY=BAbc=\nLUME_LISTEN=40123\n\
            1: lo    inet 127.0.0.1/8 scope host lo\n\
            20: rmnet1    inet 10.1.2.3/30 scope global rmnet1\n\
            31: tun0    inet 100.77.1.2/32 scope global tun0\n\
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
        // From a newer phone's side.
        assert_eq!(read(1 << 61, &[9, 1]), None);
        assert!(parse(vec![0; 7]).is_err());
        assert!(parse(message(1 << 61, &[2, 2])).is_err());
    }
}
