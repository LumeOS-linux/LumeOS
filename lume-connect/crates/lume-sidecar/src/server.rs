//! Sidecar TCP streaming server (`LMSC` v3).
//!
//! Coordinates per-session:
//! 1. Authentication (ephemeral offer token or shared `~/.config/lume-connect/token`)
//! 2. Hyprland virtual display creation (`HEADLESS-sidecar`) or mirror attachment
//! 3. `/dev/uinput` multitouch + stylus + pointer/keyboard creation & Hyprland output binding
//! 4. Wayland `zwlr_screencopy` capture -> GStreamer VA-API encode -> TCP_NODELAY stream
//! 5. Live resize/rotation, dynamic bitrate control, on-demand IDR, text paste, and gestures

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use lume_protocol::SidecarCodec;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify, OwnedSemaphorePermit, RwLock, Semaphore, mpsc, watch};
use tracing::{debug, info, warn};

use crate::capture::{CapturedFrame, OutputCapturer};
use crate::crypt::{SealedReader, SealedWriter, SessionKeys};
use crate::dmabuf;
use crate::encoder::{
    EncodedUnit, IDLE_IDR_MIN_QUIET, IdrGate, NO_GPU_ENCODER, SharedFrame, SoftwareEncoderPref,
    VideoEncoder, idle_idr_wait, pull_unit_from_sink,
};
use crate::ext_capture;
use crate::ext_shm::LatestFrameSlot;
use crate::pace::{self, Pace};
use crate::hypr::{SidecarDisplay, bind_touch_and_stylus_to_output, dispatch_gesture, recommended_scale};
use crate::protocol::{
    AuthChallenge, AuthProof, BitrateControl, ClientAuth, ClientHello, FLAG_VIDEO_KEYFRAME,
    FrameType, GestureAction, RawFrame, ResizeRequest, STREAM_MAGIC, STREAM_VERSION, ServerHello,
    decode_key_packet, decode_pointer_packet, decode_stylus_packet, decode_touch_frame,
    MAX_HANDSHAKE_FRAME_BYTES, read_frame_up_to, read_preamble_version, write_frame,
    write_preamble,
};
use crate::lumecomp::{
    CompEvent, CompKeyMessage, CompPenMessage, MAX_TEXT_COMMIT, PointerState, ScreenMap, TouchState,
    pen_as_pointer, pen_pointer_packets, text_commit_too_long,
};
use crate::uinput::{DeviceNames, InputInjector};

#[derive(Clone)]
pub struct ServerAuth {
    /// Persistent shared secret (e.g. `~/.config/lume-connect/token`), optional.
    pub master_token: Option<String>,
    /// Ephemeral single-session tokens issued via `SidecarOffer`.
    pub session_tokens: Arc<RwLock<HashSet<String>>>,
    /// Over the relay: the device and the pair's key for the Sidecar, and nothing else is let in
    /// (`auth::relay_secret`). The relay has the token.
    pair: Option<(String, [u8; 32])>,
}

impl ServerAuth {
    pub fn new(master_token: Option<String>) -> Self {
        Self {
            master_token,
            session_tokens: Arc::new(RwLock::new(HashSet::new())),
            pair: None,
        }
    }

    /// Only `device`, by the key it and this desktop agreed on over the cable.
    pub(crate) fn of_pair(device: String, key: [u8; 32]) -> Self {
        Self { pair: Some((device, key)), ..Self::new(None) }
    }

    pub async fn register_session_token(&self, token: String) {
        self.session_tokens.write().await.insert(token);
    }

    /// The client proved it knows one of the tokens (master or of one session): the proof of
    /// the server with that token, for [`AuthProof`], and the token (the keys come from it).
    /// `None` refuses it.
    pub async fn verify(
        &self,
        server_nonce: &str,
        client: &ClientAuth,
        channel: &str,
        hello_digest: &str,
    ) -> Option<(String, String)> {
        // A client nonce equal to the server's would let a reflected exchange pass for one.
        if !crate::auth::is_nonce(&client.nonce) || client.nonce == server_nonce {
            return None;
        }
        let given = client.mac.to_ascii_lowercase();
        let sessions = self.session_tokens.read().await;
        self.master_token
            .iter()
            .chain(sessions.iter())
            .filter(|t| !t.is_empty())
            .find(|t| {
                let mac = crate::auth::client_mac(t, server_nonce, &client.nonce, channel, hello_digest);
                constant_time_eq(mac.as_bytes(), given.as_bytes())
            })
            .map(|t| {
                let mac = crate::auth::server_mac(t, server_nonce, &client.nonce, channel, hello_digest);
                (mac, t.clone())
            })
    }
}

/// A `ServerHello` that refuses, with why.
fn refusal(session_id: String, error: &str) -> ServerHello {
    ServerHello {
        ok: false,
        session_id,
        codec: SidecarCodec::H264,
        width: 0,
        height: 0,
        fps: 0,
        scale: 1.0,
        output_name: String::new(),
        error: Some(error.into()),
        transport: None,
    }
}

async fn send_json<W: AsyncWrite + Unpin, T: serde::Serialize>(
    w: &mut W,
    kind: FrameType,
    msg: &T,
) -> std::io::Result<()> {
    let raw = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
    write_frame(w, kind, 0, &raw).await?;
    w.flush().await
}

/// How long the whole handshake may take: preambles, challenge, `ClientHello` and proof. A
/// connection that sends nothing, or reads nothing, lets go of its task and descriptor by then.
/// The app gives up on a dial in 3 s; over Tailscale the handshake is well under one.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const PREAMBLE_FAILED: &str = "preamble failed";

/// Protocol 3 up to an authenticated `ClientHello` (see [`crate::auth`]): the server's preamble
/// and challenge, the client's proof, and the server's own proof; then the keys of the sealed
/// stream ([`crate::crypt`]). An app of protocol 1 is told to update, and what it sent after its
/// preamble (the token, in the clear) is never read. One of protocol 2 gets our preamble, and
/// says the version is not its own.
pub async fn handshake<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R,
    writer: &mut W,
    auth: &ServerAuth,
) -> Result<(ClientHello, SessionKeys), String> {
    handshake_within(HANDSHAKE_TIMEOUT, reader, writer, auth).await
}

async fn handshake_within<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    limit: Duration,
    reader: &mut R,
    writer: &mut W,
    auth: &ServerAuth,
) -> Result<(ClientHello, SessionKeys), String> {
    tokio::time::timeout(limit, handshake_steps(reader, writer, auth))
        .await
        .map_err(|_| format!("handshake not done in {} s", limit.as_secs_f32()))?
}

async fn handshake_steps<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R,
    writer: &mut W,
    auth: &ServerAuth,
) -> Result<(ClientHello, SessionKeys), String> {
    let version = read_preamble_version(reader)
        .await
        .map_err(|e| format!("{PREAMBLE_FAILED}: {e}"))?;
    if version != STREAM_VERSION {
        if version == 1 {
            // In the old framing, so the old app shows it.
            let mut old = Vec::from(&STREAM_MAGIC[..]);
            old.push(version);
            let _ = writer.write_all(&old).await;
            let _ = send_json(
                writer,
                FrameType::ServerHello,
                &refusal(String::new(), "Sidecar protocol 1 refused: update Lume Connect"),
            )
            .await;
        } else if version == 2 {
            // The app of protocol 2 reads it and says the host speaks another version.
            let _ = write_preamble(writer).await;
            let _ = writer.flush().await;
        }
        return Err(format!("protocol {version} refused"));
    }
    write_preamble(writer)
        .await
        .map_err(|e| format!("write preamble failed: {e}"))?;
    let server_nonce = crate::auth::new_nonce().map_err(|e| format!("no random nonce: {e}"))?;
    let ephemeral = match auth.pair {
        Some(_) => Some(lume_secure::Ephemeral::new().map_err(|e| e.to_string())?),
        None => None,
    };
    let challenge = AuthChallenge {
        nonce: server_nonce.clone(),
        point: ephemeral.as_ref().map(|e| hex::encode(e.public)),
    };
    send_json(writer, FrameType::AuthChallenge, &challenge)
        .await
        .map_err(|e| format!("write AuthChallenge failed: {e}"))?;
    let hello_frame = read_frame_up_to(reader, MAX_HANDSHAKE_FRAME_BYTES)
        .await
        .map_err(|e| format!("failed reading ClientHello: {e}"))?;
    if hello_frame.frame_type != FrameType::ClientHello {
        return Err(format!("expected ClientHello, got {:?}", hello_frame.frame_type));
    }
    let hello: ClientHello = serde_json::from_slice(&hello_frame.payload)
        .map_err(|e| format!("invalid ClientHello JSON: {e}"))?;
    let channel = match hello.channel.as_deref() {
        None | Some("video") => "video",
        Some("input") => "input",
        Some(other) => {
            let _ = send_json(writer, FrameType::ServerHello, &refusal(String::new(), "unknown channel")).await;
            return Err(format!("unknown channel {other:?}"));
        }
    };
    // Over the relay only the pair's key counts, and only for its own device.
    let of_pair;
    let auth = match (&auth.pair, ephemeral) {
        (Some((device, key)), Some(ephemeral)) => {
            let public = ephemeral.public;
            let point = hello
                .auth
                .as_ref()
                .filter(|_| hello.device_id == *device)
                .and_then(|a| hex::decode(a.point.as_ref()?).ok());
            let secret = point.and_then(|point| {
                let shared = ephemeral.agree(&point)?;
                Some(crate::auth::relay_secret(key, &shared, &public, &point))
            });
            of_pair = ServerAuth::new(secret);
            &of_pair
        }
        _ => auth,
    };
    // The MAC covers the whole hello, so nothing in it is acted on unless it came as sent.
    let proof = match &hello.auth {
        Some(client) => match crate::auth::hello_as_maced(&hello_frame.payload, &client.mac) {
            Some(maced) => {
                let digest = crate::auth::hello_digest(&maced);
                auth.verify(&server_nonce, client, channel, &digest).await
            }
            None => None,
        },
        None => None,
    };
    let Some((mac, token)) = proof else {
        let _ = send_json(writer, FrameType::ServerHello, &refusal(String::new(), "authentication failed")).await;
        return Err("client authentication rejected".into());
    };
    let keys = crate::crypt::derive(&token, &server_nonce, &client_nonce_of(&hello), channel, &hello_frame.payload);
    send_json(writer, FrameType::AuthProof, &AuthProof { mac })
        .await
        .map_err(|e| format!("write AuthProof failed: {e}"))?;
    Ok((hello, keys))
}

fn client_nonce_of(hello: &ClientHello) -> String {
    hello.auth.as_ref().map(|a| a.nonce.clone()).unwrap_or_default()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

enum ControlCmd {
    SetBitrate(u32),
    Reconfigure { fps: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VideoPathMode {
    Normal,
    Off,
    Software(SoftwareEncoderPref),
}

fn parse_video_path_mode(video_env: Option<&str>, swenc_env: Option<&str>) -> VideoPathMode {
    let video = video_env.unwrap_or("").trim().to_ascii_lowercase();
    if video == "off" {
        return VideoPathMode::Off;
    }
    let swenc = swenc_env.unwrap_or("").trim().to_ascii_lowercase();
    match swenc.as_str() {
        "1" | "true" | "yes" => return VideoPathMode::Software(SoftwareEncoderPref::Auto),
        "x264" | "x264enc" => return VideoPathMode::Software(SoftwareEncoderPref::X264),
        "openh264" | "openh264enc" => return VideoPathMode::Software(SoftwareEncoderPref::OpenH264),
        _ => {}
    }
    if video == "shm" {
        return VideoPathMode::Software(SoftwareEncoderPref::Auto);
    }
    VideoPathMode::Normal
}

fn current_video_path_mode() -> VideoPathMode {
    let video = std::env::var("LUME_SIDECAR_VIDEO").ok();
    let swenc = std::env::var("LUME_SIDECAR_SWENC").ok();
    parse_video_path_mode(video.as_deref(), swenc.as_deref())
}

enum FrameSource {
    Channel(std::sync::mpsc::Receiver<CapturedFrame>),
    Latest(LatestFrameSlot),
}

impl FrameSource {
    fn recv_timeout(&self, timeout: Duration) -> Result<Option<CapturedFrame>, ()> {
        match self {
            Self::Channel(rx) => match rx.recv_timeout(timeout) {
                Ok(f) => Ok(Some(f)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Ok(None),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(()),
            },
            Self::Latest(slot) => slot.take_timeout(timeout),
        }
    }
}

type ActiveInputSlot = Arc<RwLock<Option<(String, mpsc::Sender<RawFrame>)>>>;
type ActiveCancelSlot = Arc<Mutex<Place>>;

/// The one place there is for a session, and the devices that lost it to another one.
#[derive(Default)]
struct Place {
    on: Option<Holder>,
    /// Each until its app comes back by itself and is told ([`take_over`]), or [`OUSTED_FOR`].
    ousted: HashMap<String, tokio::time::Instant>,
}

/// The session that is on, how to stop it, and its device.
struct Holder {
    stop: Arc<AtomicBool>,
    notify: Arc<Notify>,
    device: String,
    /// Closed when its [`Turn`] is gone.
    gone: watch::Receiver<()>,
}

/// Held by the task of a session from [`take_over`] to its very end. However that ends, the
/// session is over then: what it left in [`Place`] turns nobody away, and it has let go of
/// `sidecar.sock`.
struct Turn {
    stop: Arc<AtomicBool>,
    notify: Arc<Notify>,
    _here: watch::Sender<()>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// How long the one before gets to end; it takes some 30 ms. After it, lume-comp has the word.
const TO_LET_GO: Duration = Duration::from_secs(1);

/// For how long an app that lost its session tries again by itself (60 s), and a little more.
const OUSTED_FOR: Duration = Duration::from_secs(65);
const ANOTHER_DEVICE: &str =
    "Outro aparelho está usando o Sidecar. Para usar neste, abra o Sidecar de novo";

/// Connections the server holds at once, in any state. A session takes two (video and input).
const MAX_CONNECTIONS: usize = 64;
/// Handshakes in flight at once from the loopback (USB through adb, or a local forward), from
/// everyone else, and from one address that is not the loopback. Someone on the LAN without the
/// token can keep his share busy for [`HANDSHAKE_TIMEOUT`] at a time, never the USB's, and never
/// more than [`MAX_HANDSHAKE_FRAME_BYTES`] of memory for each.
const PENDING_LOCAL: usize = 16;
const PENDING_REMOTE: usize = 32;
const PENDING_PER_ADDRESS: usize = 4;

/// The limits above.
struct Gate {
    connections: Arc<Semaphore>,
    local: Arc<Semaphore>,
    remote: Arc<Semaphore>,
    per_address: Arc<StdMutex<HashMap<IpAddr, usize>>>,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            local: Arc::new(Semaphore::new(PENDING_LOCAL)),
            remote: Arc::new(Semaphore::new(PENDING_REMOTE)),
            per_address: Arc::new(StdMutex::new(HashMap::new())),
        }
    }
}

impl Gate {
    /// A place for a new connection from `ip`, and one for its handshake; `None` refuses it.
    fn admit(&self, ip: IpAddr) -> Option<(OwnedSemaphorePermit, Pending)> {
        let ip = ip.to_canonical();
        let connection = self.connections.clone().try_acquire_owned().ok()?;
        if ip.is_loopback() {
            let slot = self.local.clone().try_acquire_owned().ok()?;
            return Some((connection, Pending { _slot: slot, address: None }));
        }
        let slot = self.remote.clone().try_acquire_owned().ok()?;
        {
            let mut per = self.per_address.lock().unwrap_or_else(|e| e.into_inner());
            let n = per.entry(ip).or_insert(0);
            if *n >= PENDING_PER_ADDRESS {
                return None;
            }
            *n += 1;
        }
        let address = Some((ip, self.per_address.clone()));
        Some((connection, Pending { _slot: slot, address }))
    }
}

/// A handshake in flight; dropped when it is done, either way.
struct Pending {
    _slot: OwnedSemaphorePermit,
    address: Option<(IpAddr, Arc<StdMutex<HashMap<IpAddr, usize>>>)>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some((ip, per)) = &self.address {
            let mut per = per.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = per.get_mut(ip) {
                *n -= 1;
                if *n == 0 {
                    per.remove(ip);
                }
            }
        }
    }
}

/// Runs the Sidecar TCP server on `bind_addr`. Supports dual-channel sessions:
/// - Primary socket (`channel = "video"`): 100% unidirectional Video stream PC -> Android.
/// - Secondary socket (`channel = "input"`): dedicated Touch / Stylus / Keyboard / Ping channel
///   attaching to the active `session_id`, preventing reverse traffic from triggering `adbd` Nagle
///   turnaround stalls on the video stream!
///
/// `relayed`: the devices that come over the relay ([`crate::relay`]), under the same rules: one
/// session at a time, whichever way it came.
pub async fn run_server(
    listener: TcpListener,
    auth: ServerAuth,
    mut relayed: mpsc::Receiver<crate::relay::Relayed>,
) -> std::io::Result<()> {
    let addr: SocketAddr = listener.local_addr()?;
    info!(%addr, "lume-sidecar server listening");

    let active_cancel = ActiveCancelSlot::default();
    let active_input: ActiveInputSlot = Arc::new(RwLock::new(None));
    let gate = Gate::default();

    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            Some(met) = relayed.recv() => {
                let (active_cancel, active_input) = (active_cancel.clone(), active_input.clone());
                tokio::spawn(async move {
                    let auth = ServerAuth::of_pair(met.device.clone(), met.key);
                    let from = Came::Relay(met.device, met.spent);
                    info!(peer = %from, "Sidecar client connected");
                    match handle_client(met.reader, met.writer, from, auth, active_cancel, active_input, None).await {
                        Ok(()) => info!("Sidecar session over the relay ended cleanly"),
                        Err(e) => warn!(error = %e, "Sidecar session over the relay ended with error"),
                    }
                });
                continue;
            }
        };
        let (stream, peer) = match accepted {
            Ok(accepted) => accepted,
            Err(e) => {
                // Out of descriptors (EMFILE) or a connection reset before it was taken: wait a
                // little and go on, the listener stays up.
                warn!(error = %e, "accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Some((connection, pending)) = gate.admit(peer.ip()) else {
            // Dropped at once: no task, no buffer, nothing read.
            debug!(%peer, "too many connections at once, refused");
            continue;
        };
        let _ = stream.set_nodelay(true);
        // Enable TCP_QUICKACK on Linux to prevent 40 ms Delayed-ACK stalls on small CQP P-frames.
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let one: libc::c_int = 1;
            // SAFETY: valid TCP socket fd and standard Linux TCP_QUICKACK option.
            unsafe {
                libc::setsockopt(
                    stream.as_raw_fd(),
                    libc::IPPROTO_TCP,
                    libc::TCP_QUICKACK,
                    (&one as *const libc::c_int).cast(),
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                );
            }
        }
        let auth = auth.clone();
        let active_cancel = active_cancel.clone();
        let active_input = active_input.clone();

        tokio::spawn(async move {
            let _connection = connection;
            info!(%peer, "Sidecar client connected");
            let (reader, writer) = stream.into_split();
            let result = handle_client(
                reader,
                writer,
                Came::Straight(peer),
                auth,
                active_cancel,
                active_input,
                Some(pending),
            )
            .await;
            if let Err(e) = result {
                if e.starts_with(PREAMBLE_FAILED) && e.contains("eof") {
                    // The app dials every address at once and closes the ones it does not keep.
                    debug!(%peer, "connection closed before its preamble");
                    return;
                }
                warn!(%peer, error = %e, "Sidecar session ended with error");
            } else {
                info!(%peer, "Sidecar session ended cleanly");
            }
        });
    }
}

/// Where a client came from.
enum Came {
    Straight(SocketAddr),
    /// This device, over the relay; and whether the month's allowance there is spent.
    Relay(String, Arc<AtomicBool>),
}

impl Came {
    fn transport(&self) -> crate::transport::Transport {
        match self {
            Came::Straight(peer) => crate::transport::transport_of_peer(peer.ip()),
            Came::Relay(..) => crate::transport::Transport::Wifi,
        }
    }

    fn address(&self) -> Option<&SocketAddr> {
        match self {
            Came::Straight(peer) => Some(peer),
            Came::Relay(..) => None,
        }
    }
}

impl std::fmt::Display for Came {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Came::Straight(peer) => peer.fmt(f),
            Came::Relay(device, _) => write!(f, "{device} over the relay"),
        }
    }
}

async fn handle_client<R, W>(
    mut reader: R,
    mut writer: W,
    peer: Came,
    auth: ServerAuth,
    active_cancel: ActiveCancelSlot,
    active_input: ActiveInputSlot,
    pending: Option<Pending>,
) -> Result<(), String>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{

    // Nothing else happens before both sides proved they know the token, and all that follows is
    // sealed (protocol 3).
    let (hello, keys) = handshake(&mut reader, &mut writer, &auth).await?;
    drop(pending);
    let mut reader = SealedReader::new(reader, &keys.client);
    let mut writer = SealedWriter::new(writer, &keys.server);

    // Secondary dedicated Input + Control channel attaching to the live video session.
    if hello.channel.as_deref() == Some("input") {
        let req_sid = hello.session_id.clone().unwrap_or_default();
        let tx = {
            let guard = active_input.read().await;
            guard
                .as_ref()
                .filter(|(sid, _)| sid == &req_sid)
                .map(|(_, tx)| tx.clone())
        };
        let Some(input_tx) = tx else {
            let reject = ServerHello {
                ok: false,
                session_id: req_sid,
                codec: SidecarCodec::H264,
                width: 0,
                height: 0,
                fps: 0,
                scale: 1.0,
                output_name: String::new(),
                error: Some("no matching active video session".into()),
                transport: None,
            };
            if let Ok(raw) = serde_json::to_vec(&reject) {
                let _ = writer.write_frame(FrameType::ServerHello, 0, &raw).await;
                let _ = writer.flush().await;
            }
            return Err("input channel rejected: session_id mismatch".into());
        };

        let ok_reply = ServerHello {
            ok: true,
            session_id: req_sid.clone(),
            codec: SidecarCodec::H264,
            width: 0,
            height: 0,
            fps: 0,
            scale: 1.0,
            output_name: String::new(),
            error: None,
            transport: None,
        };
        let raw = serde_json::to_vec(&ok_reply).map_err(|e| e.to_string())?;
        writer
            .write_frame(FrameType::ServerHello, 0, &raw)
            .await
            .map_err(|e| format!("input channel hello failed: {e}"))?;
        writer
            .flush()
            .await
            .map_err(|e| format!("input channel flush failed: {e}"))?;

        info!(%peer, session_id = %req_sid, "dedicated Input/Control channel attached");
        loop {
            let frame = match reader.read_frame().await {
                Ok(f) => f,
                Err(e) => {
                    debug!(%peer, error = %e, "input channel closed");
                    break;
                }
            };
            if frame.frame_type == FrameType::Ping {
                // Answer Ping directly on the dedicated Input/Control socket (zero impact on video!).
                if writer
                    .write_frame(FrameType::Pong, 0, &frame.payload)
                    .await
                    .is_err()
                    || writer.flush().await.is_err()
                {
                    break;
                }
                continue;
            }
            if input_tx.send(frame).await.is_err() {
                break;
            }
        }
        return Ok(());
    }

    // How this device may come (cable, Wi-Fi, automatic): the last choice made, here or on it.
    // Checked before the session that is on is touched: a connection the wrong way is refused
    // and leaves it alone.
    let transport = settle_transport(&hello);
    let came = peer.transport();
    let turn = match take_over(&hello.device_id, transport, came, &active_cancel).await {
        Ok(turn) => turn,
        Err(why) => {
            warn!(%peer, device = %hello.device_name, "{why}");
            let mut reject = refusal(String::new(), why);
            reject.transport = transport;
            if let Ok(raw) = serde_json::to_vec(&reject) {
                let _ = writer.write_frame(FrameType::ServerHello, 0, &raw).await;
                let _ = writer.flush().await;
            }
            return Err(why.into());
        }
    };
    let (session_stop, stop_notify) = (turn.stop.clone(), turn.notify.clone());

    // Either side may be the long one: a tablet held upright is 1600x2560.
    let req_w = hello.width.clamp(480, 3840) & !1;
    let req_h = hello.height.clamp(480, 3840) & !1;
    let req_fps = hello.fps.clamp(24, 120);
    let scale = hello
        .scale
        .filter(|s| *s >= 0.5 && *s <= 3.0)
        .unwrap_or_else(|| recommended_scale(req_w, req_h, hello.dpi));
    let video_path = current_video_path_mode();
    let codec = match video_path {
        VideoPathMode::Software(pref) => {
            VideoEncoder::pick_software_codec(&hello.preferred_codecs, pref)
        }
        VideoPathMode::Off => {
            VideoEncoder::pick_codec(&hello.preferred_codecs).unwrap_or(SidecarCodec::H264)
        }
        // Video only on the GPU: without a GPU encoder, a clear refusal on the tablet and the PC
        // instead of a CPU encoder that cannot hold the frame rate.
        VideoPathMode::Normal => match VideoEncoder::pick_codec(&hello.preferred_codecs) {
            Some(c) => c,
            None => {
                warn!(%peer, "{NO_GPU_ENCODER}");
                tell_pc("Sidecar não abriu", NO_GPU_ENCODER);
                let reject = ServerHello {
                    ok: false,
                    session_id: String::new(),
                    codec: SidecarCodec::H264,
                    width: 0,
                    height: 0,
                    fps: 0,
                    scale: 1.0,
                    output_name: String::new(),
                    error: Some(NO_GPU_ENCODER.to_string()),
                    transport: None,
                };
                if let Ok(raw) = serde_json::to_vec(&reject) {
                    let _ = writer.write_frame(FrameType::ServerHello, 0, &raw).await;
                    let _ = writer.flush().await;
                }
                return Err(NO_GPU_ENCODER.to_string());
            }
        },
    };

    info!(
        %peer,
        device = %hello.device_name,
        mode = ?hello.mode,
        ?codec,
        width = req_w,
        height = req_h,
        fps = req_fps,
        scale,
        bitrate_kbps = hello.bitrate_kbps,
        "accepted Sidecar session"
    );

    let mut display = match SidecarDisplay::create(
        hello.mode,
        hello.placement,
        hello.mirror_output.as_deref(),
        req_w,
        req_h,
        req_fps,
        scale,
    )
    .await
    {
        Ok(d) => d,
        Err(err) => {
            let reject = ServerHello {
                ok: false,
                session_id: String::new(),
                codec,
                width: 0,
                height: 0,
                fps: 0,
                scale: 1.0,
                output_name: String::new(),
                error: Some(err.clone()),
                transport: None,
            };
            if let Ok(raw) = serde_json::to_vec(&reject) {
                let _ = writer.write_frame(FrameType::ServerHello, 0, &raw).await;
                let _ = writer.flush().await;
            }
            return Err(err);
        }
    };
    // Universal Control leaves this device alone until the session ends.
    let _universal_paused = crate::presence::Mark::new(&hello.device_id, &hello.device_name, hello.mode, peer.address());

    // Under lume-comp (F16b `sidecar.sock`), touch and pen travel directly over the
    // compositor's socket with no `/dev/uinput` needed. Keep `InputInjector` only for
    // the non-lume-comp (Hyprland) backend.
    let mut screen_map = display.comp.as_ref().map(|comp| ScreenMap::of(&comp.info));
    let mut comp_events = display.comp_events.take();
    let mut touch_state = TouchState::default();
    let mut pointer_state = PointerState::default();
    let pen_as_pointer = pen_as_pointer();
    if pen_as_pointer {
        info!("LUME_SIDECAR_PEN=pointer: the pen goes to lume-comp as the pointer");
    }
    let mut injector = if display.comp.is_some() {
        None
    } else {
        match InputInjector::with_names(&DeviceNames::default()) {
            Ok(inj) => Some(inj),
            Err(e) => {
                warn!(
                    error = %e,
                    "could not open /dev/uinput; streaming display in view-only mode (add user to 'uinput' or 'input' group)"
                );
                None
            }
        }
    };

    if let Some(inj) = injector.as_mut() {
        // Give udev/libinput a brief beat to register the new uinput devices before binding.
        tokio::time::sleep(Duration::from_millis(120)).await;
        bind_touch_and_stylus_to_output(&display.output_name).await;
        if let Err(e) = inj.announce_pen() {
            warn!(error = %e, "pen proximity announce failed");
        }
    }

    let session_id = uuid::Uuid::new_v4().simple().to_string();
    let (input_chan_tx, mut input_chan_rx) = mpsc::channel::<RawFrame>(256);
    {
        *active_input.write().await = Some((session_id.clone(), input_chan_tx));
    }

    // Send ServerHello immediately so Android can prepare MediaCodec + Surface + Input channel.
    let server_hello = ServerHello {
        ok: true,
        session_id: session_id.clone(),
        codec,
        width: display.width,
        height: display.height,
        fps: display.fps,
        scale: display.scale,
        output_name: display.output_name.clone(),
        error: None,
        transport,
    };
    let hello_json = serde_json::to_vec(&server_hello).map_err(|e| e.to_string())?;
    writer
        .write_frame(FrameType::ServerHello, 0, &hello_json)
        .await
        .map_err(|e| format!("write ServerHello failed: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("flush ServerHello failed: {e}"))?;

    let (au_tx, mut au_rx) = mpsc::channel::<EncodedUnit>(16);
    let (ctrl_tx, ctrl_rx) = std::sync::mpsc::channel::<ControlCmd>();
    let (pong_tx, mut pong_rx) = mpsc::channel::<Vec<u8>>(8);

    // Backend priority:
    // 1. Native `ext_image_copy_capture_v1` -> GBM DMA-BUF -> GStreamer VA-API (persistent
    //    session: 0% idle GPU natively, 0 screencast IPC spam, <1 ms wake, 0-ms AU framing).
    // 2. `wf-recorder` DMA-BUF VA-API fallback (with SIGSTOP idle sleep).
    // 3. Wayland SHM screencopy + GStreamer fallback.
    // LUME_SIDECAR_VIDEO=off: screen and input without the video path, to tell a capture or
    // encoder problem apart from the rest (and to test input where there is no GPU).
    // LUME_SIDECAR_SWENC=1 (or LUME_SIDECAR_VIDEO=shm): the picture through shared memory and a
    // software encoder (x264enc / openh264enc), to prove the whole chain where there is no VA-API
    // (a test VM). Slow; never alters the normal path when unset.
    let video_off = matches!(video_path, VideoPathMode::Off);
    let sw_pref = match video_path {
        VideoPathMode::Software(pref) => Some(pref),
        _ => None,
    };
    let under_lume_comp = display.comp.is_some();
    if video_off {
        warn!("LUME_SIDECAR_VIDEO=off: no video for this session");
    }
    if let Some(pref) = sw_pref {
        warn!(?pref, shm = under_lume_comp, "software video encoding active (LUME_SIDECAR_SWENC / LUME_SIDECAR_VIDEO=shm)");
    }
    let use_ext_capture = !video_off && sw_pref.is_none() && ext_capture::is_available(codec);
    // wf-recorder speaks `zwlr_screencopy`, which lume-comp does not have.
    let use_dmabuf = !video_off
        && sw_pref.is_none()
        && !use_ext_capture
        && !under_lume_comp
        && dmabuf::is_available();
    // Under lume-comp the frames come through `ext_image_copy_capture` in shared memory
    // whenever the zero-copy path is out (software test mode, or no `va` element for `codec`).
    let video_shm = under_lume_comp && !use_ext_capture;
    if under_lume_comp && !use_ext_capture && !video_off && sw_pref.is_none() {
        warn!(
            ?codec,
            "zero-copy capture unavailable for this codec; frames go through shared memory to the GPU encoder"
        );
    }
    let (wake_tx, _wake_rx) = watch::channel(0u64);
    let idr_gate = Arc::new(IdrGate::default());
    let pace = matches!(peer, Came::Relay(..)).then(|| Arc::new(Pace::new(pace::RELAY)));
    let mut keep_au_tx: Option<mpsc::Sender<EncodedUnit>> = None;
    let mut capturer: Option<OutputCapturer> = None;
    let mut shm_slot: Option<LatestFrameSlot> = None;
    let mut shm_thread: Option<std::thread::JoinHandle<()>> = None;
    let mut enc_thread: Option<std::thread::JoinHandle<()>> = None;
    let mut dmabuf_task: Option<tokio::task::JoinHandle<()>> = None;

    if use_ext_capture {
        let out_name = display.output_name.clone();
        let stop_bg = session_stop.clone();
        let idr_bg = idr_gate.clone();
        let bitrate = hello.bitrate_kbps;
        let pace_bg = pace.clone();
        enc_thread = Some(
            std::thread::Builder::new()
                .name("sidecar-ext-dmabuf".into())
                .spawn(move || {
                    if let Err(e) = ext_capture::run_ext_capture_blocking(
                        out_name,
                        codec,
                        bitrate,
                        au_tx,
                        idr_bg,
                        stop_bg.clone(),
                        pace_bg,
                    ) {
                        warn!(error = %e, "native ext_image_copy_capture DMA-BUF pipeline failed");
                        tell_pc("Sidecar sem vídeo", &format!("A captura e codificação na placa falhou: {e}"));
                        stop_bg.store(true, Ordering::Relaxed);
                    }
                })
                .map_err(|e| format!("failed spawning ext_capture thread: {e}"))?,
        );
    } else if use_dmabuf {
        let out_name = display.output_name.clone();
        let stop_bg = session_stop.clone();
        let wake_bg = wake_tx.clone();
        let fps = display.fps;
        let bitrate = hello.bitrate_kbps;
        dmabuf_task = Some(tokio::spawn(async move {
            if let Err(e) = dmabuf::run_dmabuf_pipeline(
                out_name,
                codec,
                fps,
                bitrate,
                au_tx,
                wake_bg,
                stop_bg.clone(),
            )
            .await
            {
                warn!(error = %e, "DMA-BUF capture pipeline failed");
                tell_pc("Sidecar sem vídeo", &format!("A captura e codificação na placa falhou: {e}"));
                stop_bg.store(true, Ordering::Relaxed);
            }
        }));
    } else if !video_off {
        let frame_source = if video_shm {
            let slot = LatestFrameSlot::new();
            let slot_cap = slot.clone();
            shm_slot = Some(slot.clone());
            let out_name = display.output_name.clone();
            let stop_bg = session_stop.clone();
            shm_thread = Some(
                std::thread::Builder::new()
                    .name("sidecar-ext-shm".into())
                    .spawn(move || {
                        if let Err(e) =
                            crate::ext_shm::run_ext_shm_blocking(out_name, slot_cap, stop_bg.clone())
                        {
                            warn!(error = %e, "Sidecar SHM capture failed");
                            stop_bg.store(true, Ordering::Relaxed);
                        }
                    })
                    .map_err(|e| format!("failed spawning SHM capture thread: {e}"))?,
            );
            FrameSource::Latest(slot)
        } else {
            let (frame_tx, frame_rx) = std::sync::mpsc::sync_channel::<CapturedFrame>(1);
            capturer = Some(OutputCapturer::start(
                display.output_name.clone(),
                display.fps,
                frame_tx,
            )?);
            FrameSource::Channel(frame_rx)
        };
        let enc_stop = session_stop.clone();
        let enc_idr = idr_gate.clone();
        let enc_fps = display.fps;
        let enc_bitrate = hello.bitrate_kbps;
        let enc_pace = pace.clone();
        enc_thread = Some(
            std::thread::Builder::new()
                .name("sidecar-encode".into())
                .spawn(move || {
                    encode_worker(
                        codec,
                        sw_pref,
                        enc_fps,
                        enc_bitrate,
                        frame_source,
                        ctrl_rx,
                        enc_idr,
                        au_tx,
                        enc_stop,
                        enc_pace,
                    );
                })
                .map_err(|e| format!("failed spawning encode worker: {e}"))?,
        );
    } else {
        #[cfg(feature = "replay")]
        if let Some(file) = std::env::var_os("LUME_SIDECAR_REPLAY") {
            let size = std::env::var("LUME_SIDECAR_REPLAY_SIZE").ok().and_then(|s| s.parse().ok()).unwrap_or(25_000);
            let (tx, stop, pace) = (au_tx.clone(), session_stop.clone(), pace.clone());
            std::thread::spawn(move || crate::replay::run(file.as_ref(), size, tx, stop, pace));
        }
        keep_au_tx = Some(au_tx);
    }

    // Writer task: pumps video AUs + Pongs to TCP socket.
    let writer_stop = session_stop.clone();
    let writer_notify = stop_notify.clone();
    let idr_writer = idr_gate.clone();
    let over_relay = pace.is_some();
    let mut writer_task = tokio::spawn(async move {
        let mut seq: u32 = 0;
        let mut win_start = std::time::Instant::now();
        let mut last_au: Option<std::time::Instant> = None;
        let mut win_frames: u32 = 0;
        let mut win_keys: u32 = 0;
        let mut total_keys: u32 = 0;
        let mut max_au_gap_ms: f32 = 0.0;
        let mut max_write_ms: f32 = 0.0;
        let mut pending_pong: Option<Vec<u8>> = None;
        loop {
            if writer_stop.load(Ordering::Relaxed) {
                break;
            }
            tokio::select! {
                biased;
                Some(pong_payload) = pong_rx.recv() => {
                    if over_relay {
                        // The one connection there is: the device takes a Pong that waits for the
                        // next change of the screen for a link that died.
                        if writer.write_frame(FrameType::Pong, 0, &pong_payload).await.is_err()
                            || writer.flush().await.is_err()
                        {
                            break;
                        }
                        continue;
                    }
                    // Hold Pong and coalesce it into the exact same TCP write as the next VideoAu
                    // (within <=16.6 ms) so adbd's Nagle never stalls the next video frame by 40 ms!
                    pending_pong = Some(pong_payload);
                }
                maybe_au = au_rx.recv() => {
                    let Some(au) = maybe_au else {
                        break;
                    };
                    let now = std::time::Instant::now();
                    if let Some(prev) = last_au {
                        let gap = (now - prev).as_secs_f32() * 1000.0;
                        if gap > max_au_gap_ms {
                            max_au_gap_ms = gap;
                        }
                    }
                    last_au = Some(now);
                    if au.is_keyframe {
                        win_keys += 1;
                        total_keys += 1;
                    }
                    let flags = if au.is_keyframe { FLAG_VIDEO_KEYFRAME } else { 0 };
                    seq = seq.wrapping_add(1);
                    let t_w = std::time::Instant::now();
                    if let Some(pong) = pending_pong.take() {
                        // Single coalesced write: VideoAu + Pong together in one syscall.
                        let pts = au.pts_us.to_be_bytes();
                        let seq_be = seq.to_be_bytes();
                        let frames: [(FrameType, u32, &[&[u8]]); 2] = [
                            (FrameType::VideoAu, flags, &[&pts, &seq_be, &au.data]),
                            (FrameType::Pong, 0, &[&pong]),
                        ];
                        if writer.write_frames(&frames).await.is_err() {
                            break;
                        }
                    } else if writer.write_video_au(au.pts_us, seq, flags, &au.data).await.is_err() {
                        break;
                    }
                    if writer.flush().await.is_err() {
                        break;
                    }
                    let w_ms = t_w.elapsed().as_secs_f32() * 1000.0;
                    if w_ms > max_write_ms {
                        max_write_ms = w_ms;
                    }
                    win_frames += 1;
                    let el = win_start.elapsed().as_secs_f32();
                    if el >= 1.0 {
                        info!(
                            fps = format!("{:.1}", win_frames as f32 / el),
                            keys = win_keys,
                            total_keys,
                            total_aus = seq,
                            idr_requests = idr_writer.request_count(),
                            idr_forced = idr_writer.forced_count(),
                            host_gap_max_ms = format!("{:.1}", max_au_gap_ms),
                            write_max_ms = format!("{:.2}", max_write_ms),
                            seal_max_ms = format!("{:.2}", writer.take_seal_max_ms()),
                            "host stream stats"
                        );
                        win_frames = 0;
                        win_keys = 0;
                        max_au_gap_ms = 0.0;
                        max_write_ms = 0.0;
                        win_start = std::time::Instant::now();
                    }
                }
            }
        }
        info!(
            total_aus = seq,
            total_keys,
            idr_requests = idr_writer.request_count(),
            idr_forced = idr_writer.forced_count(),
            "host video writer ended"
        );
        writer_stop.store(true, Ordering::Relaxed);
        writer_notify.notify_waiters();
    });

    // The month's use of the relay, and a picture gone coarse in motion made sharp again when the
    // screen is still.
    let relay_task = pace.clone().map(|pace| {
        let idr = idr_gate.clone();
        let spent = match &peer {
            Came::Relay(_, spent) => spent.clone(),
            Came::Straight(_) => Arc::default(),
        };
        tokio::spawn(async move {
            let mut every = tokio::time::interval(Duration::from_millis(250));
            loop {
                every.tick().await;
                if spent.load(Ordering::Relaxed) {
                    pace.spare();
                }
                if pace.sharpen() {
                    idr.record_request();
                }
            }
        })
    });

    // Reader loop: receives touch, stylus, pointer, keyboard, text, gestures, resize, ping
    // from EITHER the dedicated Input TCP socket (`input_chan_rx`) OR legacy single-socket (`reader`).
    while !session_stop.load(Ordering::Relaxed) {
        let frame = tokio::select! {
            _ = stop_notify.notified() => break,
            event = next_comp_event(&mut comp_events) => match event {
                CompEvent::Fit(mut info) => {
                    info!(output = %info.output, fit = ?info.fit, "lume-comp Sidecar output changed");
                    screen_map = Some(ScreenMap::of(&info));
                    if let Some(comp) = display.comp.as_mut() {
                        if info.token.is_none() {
                            info.token = comp.token.clone();
                        }
                        comp.info = info;
                    }
                    continue;
                }
                CompEvent::TargetLost(reason) => {
                    info!(%reason, "lume-comp Sidecar mirrored output lost");
                    break;
                }
                CompEvent::Closed => {
                    warn!("lume-comp closed sidecar.sock");
                    break;
                }
            },
            Some(f) = input_chan_rx.recv() => f,
            res = reader.read_frame() => match res {
                Ok(f) => f,
                Err(e) => {
                    debug!(%peer, error = %e, "client stream closed");
                    break;
                }
            }
        };

        match frame.frame_type {
            FrameType::TouchFrame => {
                wake_tx.send_modify(|v| *v = v.wrapping_add(1));
                if let Some(pts) = decode_touch_frame(&frame.payload) {
                    if let (Some(comp), Some(map)) = (display.comp.as_mut(), screen_map.as_ref()) {
                        if let Some(msg) = touch_state.apply(comp.info.id, &pts, map)
                            && let Err(e) = comp.send_touch(&msg)
                        {
                            warn!(error = %e, "sidecar.sock touch send failed");
                        }
                    } else if let Some(inj) = injector.as_mut()
                        && let Err(e) = inj.inject_touch(&pts)
                    {
                        warn!(error = %e, "touch inject failed");
                    }
                }
            }
            FrameType::StylusEvent => {
                wake_tx.send_modify(|v| *v = v.wrapping_add(1));
                if let Some(pkt) = decode_stylus_packet(&frame.payload) {
                    if let (Some(comp), Some(map)) = (display.comp.as_mut(), screen_map.as_ref()) {
                        if pen_as_pointer {
                            for p in pen_pointer_packets(&pkt) {
                                if let Some(msg) = pointer_state.apply(comp.info.id, &p, map)
                                    && let Err(e) = comp.send_pointer(&msg)
                                {
                                    warn!(error = %e, "sidecar.sock pointer send failed");
                                }
                            }
                        } else {
                            let msg = CompPenMessage::from_stylus(comp.info.id, &pkt, map);
                            if let Err(e) = comp.send_pen(&msg) {
                                warn!(error = %e, "sidecar.sock pen send failed");
                            }
                        }
                    } else if let Some(inj) = injector.as_mut()
                        && let Err(e) = inj.inject_stylus(&pkt)
                    {
                        warn!(error = %e, "stylus inject failed");
                    }
                }
            }
            FrameType::PointerEvent => {
                wake_tx.send_modify(|v| *v = v.wrapping_add(1));
                if let Some(pkt) = decode_pointer_packet(&frame.payload) {
                    if let (Some(comp), Some(map)) = (display.comp.as_mut(), screen_map.as_ref()) {
                        if let Some(msg) = pointer_state.apply(comp.info.id, &pkt, map)
                            && let Err(e) = comp.send_pointer(&msg)
                        {
                            warn!(error = %e, "sidecar.sock pointer send failed");
                        }
                    } else if let Some(inj) = injector.as_mut()
                        && let Err(e) = inj.inject_pointer(&pkt)
                    {
                        warn!(error = %e, "pointer inject failed");
                    }
                }
            }
            FrameType::KeyEvent => {
                wake_tx.send_modify(|v| *v = v.wrapping_add(1));
                if let Some(pkt) = decode_key_packet(&frame.payload) {
                    if let Some(comp) = display.comp.as_mut() {
                        if let Some(msg) = CompKeyMessage::from_key(comp.info.id, &pkt)
                            && let Err(e) = comp.send_key(&msg)
                        {
                            warn!(error = %e, "sidecar.sock key send failed");
                        }
                    } else if let Some(inj) = injector.as_mut()
                        && let Err(e) = inj.inject_key(&pkt)
                    {
                        warn!(error = %e, "key inject failed");
                    }
                }
            }
            FrameType::TextCommit => {
                wake_tx.send_modify(|v| *v = v.wrapping_add(1));
                if let Ok(text) = String::from_utf8(frame.payload)
                    && !text.is_empty()
                {
                    if text_commit_too_long(&text) {
                        warn!(max = MAX_TEXT_COMMIT, "text from the tablet too long: not typed");
                    } else if let Some(comp) = display.comp.as_mut() {
                        // lume-comp types it into the focused app; the clipboard is left alone.
                        if let Err(e) = comp.send_text(&text) {
                            warn!(error = %e, "sidecar.sock text send failed");
                        }
                    } else {
                        commit_utf8_text(&text, injector.as_mut()).await;
                    }
                }
            }
            FrameType::GestureAction => {
                wake_tx.send_modify(|v| *v = v.wrapping_add(1));
                // lume-comp reads the gestures from the session's touch device itself.
                if display.comp.is_none()
                    && let Ok(g) = serde_json::from_slice::<GestureAction>(&frame.payload)
                {
                    dispatch_gesture(&display.output_name, &g.action).await;
                }
            }
            FrameType::RequestKeyframe => {
                idr_gate.record_request();
                if let Some(ref slot) = shm_slot {
                    slot.wake();
                }
            }
            FrameType::BitrateControl => {
                if let Ok(b) = serde_json::from_slice::<BitrateControl>(&frame.payload) {
                    let _ = ctrl_tx.send(ControlCmd::SetBitrate(b.bitrate_kbps));
                }
            }
            FrameType::ResizeRequest => {
                if let Ok(r) = serde_json::from_slice::<ResizeRequest>(&frame.payload) {
                    let nw = r.width.clamp(480, 3840) & !1;
                    let nh = r.height.clamp(480, 3840) & !1;
                    let nfps = r.fps.unwrap_or(display.fps).clamp(24, 120);
                    // No scale asked: the one for the new size (2 at 2560x1600, 1.5 at 1920x1200),
                    // so the desktop keeps the same area and only gets sharper.
                    let nscale = r
                        .scale
                        .filter(|s| *s >= 0.5 && *s <= 3.0)
                        .unwrap_or_else(|| recommended_scale(nw, nh, 0));
                    let result = display.reconfigure(nw, nh, nfps, nscale).await;
                    if let Some(comp) = &display.comp {
                        // lume-comp let go of what was down as soon as it got the `mode`, whether
                        // the change took or not (`sidecar::change_mode`): both start from nothing.
                        touch_state.clear();
                        pointer_state.clear();
                        if result.is_ok() {
                            screen_map = Some(ScreenMap::of(&comp.info));
                        }
                    }
                    match result {
                        Err(e) => warn!(error = %e, "failed to resize virtual display"),
                        Ok(()) => {
                            let _ = ctrl_tx.send(ControlCmd::Reconfigure { fps: nfps });
                            // File work off the async thread: the session loop never waits on disk.
                            tokio::task::spawn_blocking(move || remember_size(nw, nh, nscale));
                        }
                    }
                }
            }
            FrameType::Ping => {
                let _ = pong_tx.try_send(frame.payload);
            }
            FrameType::Ack => {
                // Over the relay, how much of the video the device has read. Otherwise a
                // lightweight Delayed-ACK breaker: no response needed.
                if let (Some(pace), Ok(total)) = (&pace, frame.payload.as_slice().try_into()) {
                    pace.acked(u64::from_be_bytes(total));
                }
            }
            _ => {}
        }
        // A write was cut, or a request got no reply: lume-comp ends the session, no need to
        // wait for `Closed` behind the frames still queued.
        if display.comp.as_ref().is_some_and(|c| c.is_broken()) {
            warn!("sidecar.sock closed; the Sidecar session ends");
            break;
        }
    }

    // Clean teardown in deterministic order: release input -> stop capture/encode -> remove display.
    session_stop.store(true, Ordering::Relaxed);
    {
        let mut guard = active_input.write().await;
        if guard.as_ref().is_some_and(|(sid, _)| sid == &session_id) {
            *guard = None;
        }
    }
    if let Some(ref mut inj) = injector {
        inj.release_all();
    }
    if let Some(t) = relay_task {
        t.abort();
    }
    if let Some(t) = dmabuf_task {
        t.abort();
    }
    if let Some(mut cap) = capturer {
        cap.stop();
    }
    if let Some(slot) = shm_slot {
        slot.close();
    }
    if let Some(t) = shm_thread {
        let _ = t.join();
    }
    if let Some(t) = enc_thread {
        let _ = t.join();
    }
    drop(keep_au_tx);
    drop(pong_tx);
    let _ = tokio::time::timeout(Duration::from_millis(200), &mut writer_task).await;
    writer_task.abort();
    display.teardown().await;

    Ok(())
}

/// The next event of the lume-comp session, or never when there is none.
async fn next_comp_event(
    events: &mut Option<tokio::sync::mpsc::UnboundedReceiver<CompEvent>>,
) -> CompEvent {
    match events.as_mut() {
        Some(rx) => rx.recv().await.unwrap_or(CompEvent::Closed),
        None => std::future::pending().await,
    }
}

/// Matches an encoded unit's running-time PTS against the queue of pushed frames,
/// discarding entries for any frames dropped earlier in the pipeline (e.g. leaky
/// `appsrc`) while keeping subsequent frames aligned. Leaves the queue untouched if
/// `unit_pts_us` is not present.
fn match_pushed_pts(queue: &mut VecDeque<(u64, Instant)>, unit_pts_us: u64) -> Option<Instant> {
    let pos = queue.iter().position(|(pts, _)| *pts == unit_pts_us)?;
    for _ in 0..pos {
        queue.pop_front();
    }
    queue.pop_front().map(|(_, pushed_at)| pushed_at)
}

/// Computes a strictly monotonic microsecond PTS for either a newly captured frame
/// or an idle IDR replay of the last frame.
fn next_monotonic_pts_us(
    last_pushed: Option<(u64, Instant)>,
    incoming_pts_us: Option<u64>,
    now: Instant,
) -> u64 {
    match (last_pushed, incoming_pts_us) {
        (None, Some(pts)) => pts,
        (None, None) => 0,
        (Some((prev_pts, _)), Some(pts)) => pts.max(prev_pts.saturating_add(1)),
        (Some((prev_pts, prev_at)), None) => {
            let elapsed_us = now.saturating_duration_since(prev_at).as_micros() as u64;
            prev_pts.saturating_add(elapsed_us.max(1))
        }
    }
}

#[allow(clippy::too_many_arguments)]
/// Rebuilds after a refused frame are fine once in a while; this many in a row means the
/// encoder will not take frames at all.
const MAX_PUSH_FAILURES: u32 = 5;

fn give_up_encoding(err: &str, stop: &AtomicBool) {
    warn!(error = %err, failures = MAX_PUSH_FAILURES, "encoder keeps refusing frames; ending the session");
    tell_pc(
        "Sidecar sem vídeo",
        &format!("A placa recusou {MAX_PUSH_FAILURES} quadros seguidos: {err}"),
    );
    stop.store(true, Ordering::Relaxed);
}

fn encode_worker(
    codec: SidecarCodec,
    software_pref: Option<SoftwareEncoderPref>,
    mut fps: u32,
    mut bitrate_kbps: u32,
    frame_rx: FrameSource,
    ctrl_rx: std::sync::mpsc::Receiver<ControlCmd>,
    idr_gate: Arc<IdrGate>,
    au_tx: mpsc::Sender<EncodedUnit>,
    stop: Arc<AtomicBool>,
    pace: Option<Arc<Pace>>,
) {
    let mut paced_kbps = 0;
    let mut encoder: Option<VideoEncoder> = None;
    let mut last_frame: Option<SharedFrame> = None;
    let mut last_pushed: Option<(u64, Instant)> = None;
    let mut last_real_frame_at: Option<Instant> = None;
    let mut pull_stop: Option<Arc<AtomicBool>> = None;
    let mut pull_join: Option<std::thread::JoinHandle<()>> = None;
    let mut push_times: Arc<StdMutex<VecDeque<(u64, Instant)>>> =
        Arc::new(StdMutex::new(VecDeque::with_capacity(16)));
    // Frames the encoder refused in a row; past the limit the session ends with the reason.
    let mut push_failures: u32 = 0;

    let stop_puller = |pstop: &mut Option<Arc<AtomicBool>>,
                       pjoin: &mut Option<std::thread::JoinHandle<()>>| {
        if let Some(flag) = pstop.take() {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(j) = pjoin.take() {
            let _ = j.join();
        }
    };

    while !stop.load(Ordering::Relaxed) {
        while let Ok(cmd) = ctrl_rx.try_recv() {
            match cmd {
                // The way says the rate, not the device.
                ControlCmd::SetBitrate(_) if pace.is_some() => {}
                ControlCmd::SetBitrate(kbps) => {
                    bitrate_kbps = kbps;
                    if let Some(ref enc) = encoder {
                        enc.set_bitrate(kbps);
                    }
                }
                ControlCmd::Reconfigure { fps: nfps } => {
                    fps = nfps;
                    stop_puller(&mut pull_stop, &mut pull_join);
                    encoder = None;
                    last_frame = None;
                    last_pushed = None;
                    last_real_frame_at = None;
                }
            }
        }

        // The slot keeps only the newest frame: what is taken after the wait is what the screen
        // shows now.
        if let Some(pace) = &pace {
            if !pace.wait(&stop) {
                break;
            }
            let kbps = pace.kbps();
            if kbps.abs_diff(paced_kbps) > paced_kbps / 8 {
                paced_kbps = kbps;
                bitrate_kbps = kbps;
                if let Some(ref enc) = encoder {
                    enc.set_bitrate(kbps);
                }
            }
        }

        let wait = match (&encoder, &last_frame, last_real_frame_at) {
            (Some(_), Some(_), Some(last_at)) => {
                let now = Instant::now();
                match idle_idr_wait(
                    last_at,
                    idr_gate.time_until_ready(now),
                    now,
                    IDLE_IDR_MIN_QUIET,
                ) {
                    Some(rem) => rem.min(Duration::from_millis(100)),
                    None => Duration::from_millis(100),
                }
            }
            _ => Duration::from_millis(100),
        };

        let frame = match frame_rx.recv_timeout(wait) {
            Ok(Some(f)) => Some(f),
            Ok(None) => None,
            Err(()) => break,
        };

        let Some(frame) = frame else {
            // While genuinely idle (>= IDLE_IDR_MIN_QUIET since the last real frame),
            // re-encode the last frame as an IDR keyframe when the client requests recovery
            // so the screen never stays stuck on a dropped or corrupted picture.
            let now = Instant::now();
            if let (Some(enc), Some(cached), Some(last_at)) =
                (&encoder, &last_frame, last_real_frame_at)
                && idle_idr_wait(
                    last_at,
                    idr_gate.time_until_ready(now),
                    now,
                    IDLE_IDR_MIN_QUIET,
                ) == Some(Duration::ZERO)
                && idr_gate.take_if_ready(now)
            {
                let ok = enc.force_keyframe();
                info!(
                    ok,
                    encoder = %enc.encoder_name(),
                    idr_requests = idr_gate.request_count(),
                    idr_forced = idr_gate.forced_count(),
                    path = "video_encoder",
                    idle = true,
                    "forced IDR keyframe from last frame while idle"
                );
                let pts_us = next_monotonic_pts_us(last_pushed, None, now);
                {
                    let mut q = push_times.lock().unwrap_or_else(|e| e.into_inner());
                    if q.len() >= 32 {
                        q.pop_front();
                    }
                    q.push_back((pts_us, now));
                }
                if let Err(e) = enc.push_shared_frame(cached, pts_us) {
                    debug!(error = %e, "idle push_shared_frame error, rebuilding encoder");
                    stop_puller(&mut pull_stop, &mut pull_join);
                    encoder = None;
                    last_frame = None;
                    last_pushed = None;
                    last_real_frame_at = None;
                    push_failures += 1;
                    if push_failures >= MAX_PUSH_FAILURES {
                        give_up_encoding(&e, &stop);
                        break;
                    }
                } else {
                    push_failures = 0;
                    last_pushed = Some((pts_us, now));
                }
            }
            continue;
        };

        let (shared, raw_pts_us) = SharedFrame::from_captured(frame);
        let need_new = match &encoder {
            Some(enc) => !enc.matches_shared_frame(&shared),
            None => true,
        };
        if need_new {
            stop_puller(&mut pull_stop, &mut pull_join);
            drop(encoder.take());
            last_pushed = None;
            let built = match software_pref {
                Some(pref) => VideoEncoder::new_software(
                    codec,
                    shared.width,
                    shared.height,
                    fps,
                    bitrate_kbps,
                    shared.gst_format_name(),
                    pref,
                ),
                None => VideoEncoder::new(
                    codec,
                    shared.width,
                    shared.height,
                    fps,
                    bitrate_kbps,
                    shared.gst_format_name(),
                ),
            };
            match built {
                Ok(enc) => {
                    let enc_name = enc.encoder_name().to_string();
                    info!(
                        encoder = %enc_name,
                        width = shared.width,
                        height = shared.height,
                        "encoder pipeline active"
                    );
                    let sink = enc.appsink();
                    let pflag = Arc::new(AtomicBool::new(false));
                    let pflag_bg = pflag.clone();
                    let stop_bg = stop.clone();
                    let tx_bg = au_tx.clone();
                    let pace_bg = pace.clone();
                    push_times = Arc::new(StdMutex::new(VecDeque::with_capacity(16)));
                    let times_bg = push_times.clone();
                    let j = std::thread::Builder::new()
                        .name("sidecar-enc-pull".into())
                        .spawn(move || {
                            let mut total_aus = 0u64;
                            let mut pts_misses = 0u64;
                            let mut win_aus = 0u64;
                            let mut win_enc_sum_ms = 0.0f64;
                            let mut win_enc_max_ms = 0.0f64;
                            let mut win_start = Instant::now();
                            while !pflag_bg.load(Ordering::Relaxed)
                                && !stop_bg.load(Ordering::Relaxed)
                            {
                                let Some(unit) =
                                    pull_unit_from_sink(&sink, Duration::from_millis(100))
                                else {
                                    continue;
                                };
                                let enc_ms = {
                                    let mut q = times_bg.lock().unwrap_or_else(|e| e.into_inner());
                                    match_pushed_pts(&mut q, unit.pts_us)
                                        .map(|t| t.elapsed().as_secs_f64() * 1000.0)
                                };
                                if enc_ms.is_none() {
                                    pts_misses += 1;
                                }
                                total_aus += 1;
                                if total_aus == 1 {
                                    info!(
                                        encoder = %enc_name,
                                        bytes = unit.data.len(),
                                        keyframe = unit.is_keyframe,
                                        enc_ms = enc_ms.map(|v| format!("{v:.2}")).unwrap_or_else(|| "n/a".into()),
                                        "first encoded AU ready"
                                    );
                                }
                                if let Some(ms) = enc_ms {
                                    win_aus += 1;
                                    win_enc_sum_ms += ms;
                                    if ms > win_enc_max_ms {
                                        win_enc_max_ms = ms;
                                    }
                                    if win_start.elapsed() >= Duration::from_secs(1) {
                                        info!(
                                            encoder = %enc_name,
                                            aus = win_aus,
                                            total_aus,
                                            pts_misses,
                                            enc_avg_ms = format!("{:.2}", win_enc_sum_ms / win_aus as f64),
                                            enc_max_ms = format!("{:.2}", win_enc_max_ms),
                                            "encoder stats"
                                        );
                                        win_aus = 0;
                                        win_enc_sum_ms = 0.0;
                                        win_enc_max_ms = 0.0;
                                        win_start = Instant::now();
                                    }
                                }
                                if let Some(pace) = &pace_bg {
                                    pace.sending(unit.data.len());
                                }
                                if tx_bg.blocking_send(unit).is_err() {
                                    stop_bg.store(true, Ordering::Relaxed);
                                    break;
                                }
                            }
                            info!(encoder = %enc_name, total_aus, pts_misses, "encoder puller ended");
                        })
                        .ok();
                    pull_stop = Some(pflag);
                    pull_join = j;
                    encoder = Some(enc);
                }
                Err(e) => {
                    // No CPU fallback: the session ends with the reason instead of retrying forever.
                    warn!(error = %e, "failed to create VideoEncoder");
                    tell_pc("Sidecar sem vídeo", &e);
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }

        if let Some(ref enc) = encoder {
            if idr_gate.take_if_ready(Instant::now()) {
                let ok = enc.force_keyframe();
                info!(
                    ok,
                    encoder = %enc.encoder_name(),
                    idr_requests = idr_gate.request_count(),
                    idr_forced = idr_gate.forced_count(),
                    path = "video_encoder",
                    idle = false,
                    "forced IDR keyframe"
                );
            }
            let now = Instant::now();
            let pts_us = next_monotonic_pts_us(last_pushed, Some(raw_pts_us), now);
            {
                let mut q = push_times.lock().unwrap_or_else(|e| e.into_inner());
                if q.len() >= 32 {
                    q.pop_front();
                }
                q.push_back((pts_us, now));
            }
            if let Err(e) = enc.push_shared_frame(&shared, pts_us) {
                debug!(error = %e, "push_shared_frame error, rebuilding encoder");
                stop_puller(&mut pull_stop, &mut pull_join);
                encoder = None;
                last_frame = None;
                last_pushed = None;
                last_real_frame_at = None;
                push_failures += 1;
                if push_failures >= MAX_PUSH_FAILURES {
                    give_up_encoding(&e, &stop);
                    break;
                }
            } else {
                push_failures = 0;
                last_frame = Some(shared);
                last_pushed = Some((pts_us, now));
                last_real_frame_at = Some(now);
            }
        }
    }

    stop_puller(&mut pull_stop, &mut pull_join);
}

/// Puts `text`, typed on the device, on the clipboard, marked as secret: it may be a password,
/// and the mark keeps it out of the clipboard's history and off the other devices.
async fn copy_typed(program: &str, text: &str) -> bool {
    let Ok(mut child) = tokio::process::Command::new(program)
        .arg("--sensitive")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take()
        && stdin.write_all(text.as_bytes()).await.is_err()
    {
        return false;
    }
    child.wait().await.is_ok_and(|s| s.success())
}

/// Commits arbitrary UTF-8 text (including accents/emoji from Android soft keyboard)
/// by placing it in the Wayland clipboard and sending `Ctrl+V` via `uinput`.
async fn commit_utf8_text(text: &str, injector: Option<&mut InputInjector>) {
    if !copy_typed("wl-copy", text).await {
        // Pasting now would type whatever the clipboard had before.
        warn!("wl-copy did not take the text typed on the device: not typed");
        return;
    }
    if let Some(inj) = injector {
        // KEY_LEFTCTRL = 29, KEY_V = 47
        use crate::protocol::KeyPacket;
        let _ = inj.inject_key(&KeyPacket {
            keycode: 29,
            pressed: true,
            modifiers: 0,
        });
        let _ = inj.inject_key(&KeyPacket {
            keycode: 47,
            pressed: true,
            modifiers: 0,
        });
        let _ = inj.inject_key(&KeyPacket {
            keycode: 47,
            pressed: false,
            modifiers: 0,
        });
        let _ = inj.inject_key(&KeyPacket {
            keycode: 29,
            pressed: false,
            modifiers: 0,
        });
    }
}

/// A desktop notification on the PC (best effort, never blocks the session): the tablet gets the
/// same reason through `ServerHello.error` or the end of the session.
pub(crate) fn tell_pc(summary: &str, body: &str) {
    let (summary, body) = (summary.to_string(), body.to_string());
    let _ = std::thread::Builder::new().name("sidecar-notify".into()).spawn(move || {
        let _ = std::process::Command::new("notify-send")
            .args(["-a", "Lume Sidecar", "-u", "critical", &summary, &body])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    });
}

/// The size chosen on the tablet, kept in `sidecar.json` for the next session (the launcher
/// script reads `width`/`height` from it). Only an existing file is touched: its existence is
/// the Sidecar opt-in, never created here.
fn remember_size(width: u32, height: u32, scale: f32) {
    let Some(path) = crate::lumecomp::sidecar_config_path() else { return };
    match keep_size_in(&path, width, height, scale) {
        Ok(KeptSize::Written) => debug!(path = %path.display(), width, height, scale, "Sidecar size kept"),
        Ok(KeptSize::NoOptIn) => {}
        Ok(KeptSize::NotAnObject) => {
            warn!(path = %path.display(), "sidecar.json is not a JSON object: size not kept")
        }
        Err(e) => {
            warn!(path = %path.display(), error = %e, "could not keep the Sidecar size in sidecar.json")
        }
    }
}

/// Takes the place of the session that is on, if a connection that came `came` may have it
/// under `transport` (the choice that holds for its device): that one is stopped, given [`TO_LET_GO`]
/// to let go of `sidecar.sock` (lume-comp takes one client at a time), and this one is the one
/// to stop next. Refused, nothing is touched: the session on goes on.
///
/// The app of a session that is stopped takes it for a link that failed and comes back at once:
/// with two devices open, each would take the place from the other for ever. So the first time a
/// device comes back while another one that took its place is on, it is refused, and its app stops
/// there. The next time is someone opening it by hand, and takes the place.
async fn take_over(
    device: &str,
    transport: Option<crate::transport::TransportChoice>,
    came: crate::transport::Transport,
    active_cancel: &ActiveCancelSlot,
) -> Result<Turn, &'static str> {
    if let Some(why) = transport.and_then(|c| crate::transport::refusal(c.transport, came)) {
        return Err(why);
    }
    let (_here, gone) = watch::channel(());
    let turn = Turn { stop: Arc::default(), notify: Arc::default(), _here };
    let mut place = active_cancel.lock().await;
    let now = tokio::time::Instant::now();
    place.ousted.retain(|_, since| now.duration_since(*since) < OUSTED_FOR);
    let was_ousted = place.ousted.remove(device).is_some();
    let another = place
        .on
        .as_ref()
        .filter(|on| on.device != device && !on.stop.load(Ordering::Relaxed))
        .map(|on| on.device.clone());
    if let Some(another) = another {
        if was_ousted {
            return Err(ANOTHER_DEVICE);
        }
        place.ousted.insert(another, now);
    }
    let holder = Holder { stop: turn.stop.clone(), notify: turn.notify.clone(), device: device.into(), gone };
    if let Some(mut prev) = place.on.replace(holder) {
        prev.stop.store(true, Ordering::Relaxed);
        prev.notify.notify_waiters();
        drop(place);
        // Also when it was ending by itself: a device that closes and opens again at once comes
        // before that one has let go. The channel never carries anything: it only closes.
        if tokio::time::timeout(TO_LET_GO, prev.gone.changed()).await.is_err() {
            warn!(device = %prev.device, "the Sidecar session before is slow to end");
        }
    }
    Ok(turn)
}

/// The choice of how `hello`'s device comes that holds: the newer of the PC's (`sidecar.json`)
/// and the device's, kept in `sidecar.json` when the device's is newer (see `transport`).
fn settle_transport(hello: &ClientHello) -> Option<crate::transport::TransportChoice> {
    use crate::transport::{kept_choice, settle, with_choice};
    if hello.device_id.trim().is_empty() {
        // No device to keep it under: only what the hello says, nothing written.
        return hello.transport;
    }
    let path = crate::lumecomp::sidecar_config_path();
    let kept = path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|old| kept_choice(&old, &hello.device_id));
    let holds = settle(kept, hello.transport);
    if let (Some(path), Some(choice)) = (path, holds)
        && holds != kept
    {
        match keep_in(&path, |old| with_choice(old, &hello.device_id, choice)) {
            Ok(KeptSize::Written) => {
                info!(device = %hello.device_name, transport = ?choice.transport, "Sidecar connection choice kept")
            }
            Ok(_) => {}
            Err(e) => warn!(path = %path.display(), error = %e, "could not keep the connection choice"),
        }
    }
    holds
}

#[derive(Debug, PartialEq)]
enum KeptSize {
    Written,
    /// The file is not there (or was swapped while writing): the opt-in is someone else's call.
    NoOptIn,
    NotAnObject,
}

/// Writes the size into `path` only if it is still the same opt-in file: same mode as before,
/// a temporary name nobody else uses, data on disk before the rename, and no rename at all if
/// the file went away (or was replaced) meanwhile, so turning the Sidecar off is never undone.
fn keep_size_in(
    path: &std::path::Path,
    width: u32,
    height: u32,
    scale: f32,
) -> std::io::Result<KeptSize> {
    keep_in(path, |old| with_size(old, width, height, scale))
}

/// `edit` of `path`, written only if it is still the same opt-in file: same mode as before,
/// a temporary name nobody else uses, data on disk before the rename, and no rename at all if
/// the file went away (or was replaced) meanwhile, so turning the Sidecar off is never undone.
fn keep_in(
    path: &std::path::Path,
    edit: impl FnOnce(&str) -> Option<String>,
) -> std::io::Result<KeptSize> {
    use std::io::{Read, Write};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(KeptSize::NoOptIn),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    let mut old = String::new();
    file.read_to_string(&mut old)?;
    let Some(new) = edit(&old) else {
        return Ok(KeptSize::NotAnObject);
    };

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let tmp = path.with_extension(format!("json.{}.{nanos}.tmp", std::process::id()));
    let mode = meta.permissions().mode() & 0o777;
    let written = (|| {
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        // `mode` above passes through the umask; set it exactly.
        out.set_permissions(std::fs::Permissions::from_mode(mode))?;
        out.write_all(new.as_bytes())?;
        out.sync_all()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let same_file = std::fs::metadata(path)
        .map(|now| now.ino() == meta.ino() && now.dev() == meta.dev())
        .unwrap_or(false);
    if !same_file {
        let _ = std::fs::remove_file(&tmp);
        return Ok(KeptSize::NoOptIn);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(KeptSize::Written)
}

/// `sidecar.json` with `width`, `height` and `scale` set and every other key kept; `None` when
/// the file is not a JSON object (it is then left alone). Empty counts as `{}`.
fn with_size(old: &str, width: u32, height: u32, scale: f32) -> Option<String> {
    let mut obj = if old.trim().is_empty() {
        serde_json::Map::new()
    } else {
        match serde_json::from_str::<serde_json::Value>(old).ok()? {
            serde_json::Value::Object(m) => m,
            _ => return None,
        }
    };
    obj.insert("width".into(), width.into());
    obj.insert("height".into(), height.into());
    obj.insert("scale".into(), serde_json::json!((scale * 100.0).round() / 100.0));
    serde_json::to_string_pretty(&serde_json::Value::Object(obj)).ok().map(|s| s + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text typed on the device may be a password: it goes on the clipboard marked, or it does
    /// not go at all, and then nothing is pasted.
    #[tokio::test]
    async fn text_typed_on_the_device_is_copied_as_a_secret() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lume-sidecar-typed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tool = |name: &str, end: &str| {
            let p = dir.join(name);
            let script = format!("#!/bin/sh\necho \"$*\" > '{0}/args'\ncat > '{0}/text'\n{end}\n", dir.display());
            std::fs::write(&p, script).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p.to_str().unwrap().to_string()
        };
        assert!(copy_typed(&tool("new", "exit 0"), "açaí").await);
        assert_eq!(std::fs::read_to_string(dir.join("args")).unwrap().trim(), "--sensitive");
        assert_eq!(std::fs::read_to_string(dir.join("text")).unwrap(), "açaí");
        // A wl-copy that does not know the mark.
        assert!(!copy_typed(&tool("old", "exit 1"), "x").await);
        assert!(!copy_typed("/nonexistent/wl-copy", "x").await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The R-F25e 2nd round handshake, from the side of a client (the app, or someone else).
    mod handshake {
        use super::*;
        use crate::protocol::{STREAM_MAGIC, read_frame};
        use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

        const TOKEN: &str = "the-paired-token-of-the-tablet";

        type Outcome = Result<(ClientHello, SessionKeys), String>;

        fn hello_json(auth: Option<(&str, &str)>, channel: &str) -> Vec<u8> {
            let mut v = serde_json::json!({
                "device_id": "tab", "device_name": "Tab", "channel": channel,
                "width": 1280, "height": 800,
            });
            if let Some((nonce, mac)) = auth {
                v["auth"] = serde_json::json!({ "nonce": nonce, "mac": mac });
            }
            serde_json::to_vec(&v).unwrap()
        }

        /// A hello the way the app makes it: the MAC (of `token`, over the hello with the
        /// placeholder) written in last. `change` edits the hello before the MAC.
        fn maced(
            token: &str,
            sn: &str,
            cn: &str,
            channel: &str,
            change: impl FnOnce(&mut serde_json::Value),
        ) -> Vec<u8> {
            use crate::auth::{MAC_PLACEHOLDER, client_mac, hello_digest};
            let mut v: serde_json::Value =
                serde_json::from_slice(&hello_json(Some((cn, MAC_PLACEHOLDER)), channel)).unwrap();
            change(&mut v);
            let bytes = serde_json::to_vec(&v).unwrap();
            let mac = client_mac(token, sn, cn, channel, &hello_digest(&bytes));
            String::from_utf8(bytes).unwrap().replace(MAC_PLACEHOLDER, &mac).into_bytes()
        }

        /// The server's proof for that hello.
        fn proof_for(token: &str, sn: &str, cn: &str, channel: &str, hello: &[u8]) -> String {
            let mac: serde_json::Value = serde_json::from_slice(hello).unwrap();
            let mac = mac["auth"]["mac"].as_str().unwrap();
            let digest = crate::auth::hello_digest(&crate::auth::hello_as_maced(hello, mac).unwrap());
            crate::auth::server_mac(token, sn, cn, channel, &digest)
        }

        /// Runs the server's side on one end of a pipe; the test is the client on the other.
        fn serve(auth: ServerAuth) -> (DuplexStream, tokio::task::JoinHandle<Outcome>) {
            serve_through(auth, 64 * 1024)
        }

        /// [`serve`] over a pipe that holds only `bytes` (a client that does not read stalls the
        /// server's writes).
        fn serve_through(
            auth: ServerAuth,
            bytes: usize,
        ) -> (DuplexStream, tokio::task::JoinHandle<Outcome>) {
            let (client, server) = tokio::io::duplex(bytes);
            let task = tokio::spawn(async move {
                let (mut r, mut w) = tokio::io::split(server);
                handshake(&mut r, &mut w, &auth).await
            });
            (client, task)
        }

        async fn preamble(c: &mut DuplexStream) -> u8 {
            let mut buf = [0u8; 5];
            c.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf[..4], STREAM_MAGIC);
            buf[4]
        }

        /// Up to the challenge: the server's nonce.
        async fn challenged(c: &mut DuplexStream) -> String {
            c.write_all(b"LMSC\x03").await.unwrap();
            assert_eq!(preamble(c).await, 3);
            let f = read_frame(c).await.unwrap();
            assert_eq!(f.frame_type, FrameType::AuthChallenge);
            let ch: AuthChallenge = serde_json::from_slice(&f.payload).unwrap();
            assert!(crate::auth::is_nonce(&ch.nonce));
            ch.nonce
        }

        async fn send_hello(c: &mut DuplexStream, payload: &[u8]) {
            write_frame(c, FrameType::ClientHello, 0, payload).await.unwrap();
            c.flush().await.unwrap();
        }

        /// Waits for the server's side, at most a minute of (paused) test time.
        async fn outcome(task: tokio::task::JoinHandle<Outcome>) -> Outcome {
            tokio::time::timeout(Duration::from_secs(60), task)
                .await
                .expect("the handshake hung: no time limit")
                .unwrap()
        }

        /// R2-M1: a connection that takes the socket and sends nothing lets go of its task (and
        /// descriptor) when the handshake time is up.
        #[tokio::test(start_paused = true)]
        async fn a_client_that_sends_nothing_lets_go_in_time() {
            let (c, task) = serve(ServerAuth::new(Some(TOKEN.into())));
            let err = outcome(task).await.unwrap_err();
            assert!(err.contains("not done"), "{err}");
            drop(c);
        }

        /// R2-M1: the time limit covers the server's writes too: a client that sends its preamble
        /// and never reads stalls the challenge, and still lets go in time.
        #[tokio::test(start_paused = true)]
        async fn a_client_that_never_reads_lets_go_in_time() {
            let (mut c, task) = serve_through(ServerAuth::new(Some(TOKEN.into())), 8);
            c.write_all(b"LMSC\x03").await.unwrap();
            let err = outcome(task).await.unwrap_err();
            assert!(err.contains("not done"), "{err}");
        }

        /// R2-B1: only protocol 1 gets the "update Lume Connect" refusal, and 2 our preamble; any
        /// other version gets nothing back.
        #[tokio::test]
        async fn a_version_other_than_1_2_and_3_gets_no_reply() {
            let (mut c, task) = serve(ServerAuth::new(Some(TOKEN.into())));
            c.write_all(b"LMSC\x00").await.unwrap();
            assert!(outcome(task).await.is_err());
            let mut rest = Vec::new();
            c.read_to_end(&mut rest).await.unwrap();
            assert!(rest.is_empty(), "replied {rest:?}");
        }

        /// R2-B1: the channel is "video" or "input"; any other is refused, even with a valid MAC.
        #[tokio::test]
        async fn an_unknown_channel_is_refused_even_with_a_valid_mac() {
            let (mut c, task) = serve(ServerAuth::new(Some(TOKEN.into())));
            let sn = challenged(&mut c).await;
            let cn = crate::auth::new_nonce().unwrap();
            send_hello(&mut c, &maced(TOKEN, &sn, &cn, "audio", |_| {})).await;
            let f = read_frame(&mut c).await.unwrap();
            assert_eq!(f.frame_type, FrameType::ServerHello, "no AuthProof for an unknown channel");
            assert!(!serde_json::from_slice::<ServerHello>(&f.payload).unwrap().ok);
            assert!(outcome(task).await.is_err());
        }

        /// A1: an app of protocol 1 sends the token in the clear right after its preamble. It is
        /// refused in its own framing (so it shows why), and that token is never read.
        #[tokio::test]
        async fn protocol_1_is_refused_and_its_token_never_read() {
            let (mut c, task) = serve(ServerAuth::new(Some(TOKEN.into())));
            let old = serde_json::json!({
                "token": TOKEN, "device_id": "tab", "device_name": "Tab", "width": 1280, "height": 800
            });
            c.write_all(b"LMSC\x01").await.unwrap();
            write_frame(&mut c, FrameType::ClientHello, 0, &serde_json::to_vec(&old).unwrap()).await.unwrap();
            assert_eq!(preamble(&mut c).await, 1);
            let f = read_frame(&mut c).await.unwrap();
            assert_eq!(f.frame_type, FrameType::ServerHello);
            let sh: ServerHello = serde_json::from_slice(&f.payload).unwrap();
            assert!(!sh.ok);
            assert!(sh.error.unwrap().contains("protocol 1"));
            assert!(task.await.unwrap().is_err());
        }

        /// A1: the client proves the token, the server proves it back, and the token itself never
        /// crosses the pipe.
        #[tokio::test]
        async fn both_sides_prove_the_token_without_sending_it() {
            let (mut c, task) = serve(ServerAuth::new(Some(TOKEN.into())));
            let sn = challenged(&mut c).await;
            let cn = crate::auth::new_nonce().unwrap();
            let hello = maced(TOKEN, &sn, &cn, "video", |_| {});
            assert!(!String::from_utf8_lossy(&hello).contains(TOKEN));
            send_hello(&mut c, &hello).await;
            let f = read_frame(&mut c).await.unwrap();
            assert_eq!(f.frame_type, FrameType::AuthProof);
            let proof: AuthProof = serde_json::from_slice(&f.payload).unwrap();
            assert_eq!(proof.mac, proof_for(TOKEN, &sn, &cn, "video", &hello));
            assert!(!String::from_utf8_lossy(&f.payload).contains(TOKEN));
            let (hello, _) = task.await.unwrap().unwrap();
            assert_eq!(hello.device_id, "tab");
        }

        /// F49: an app of protocol 2 would go on in the clear after the proof. It gets only our
        /// preamble (it says the version is not its own), and no challenge.
        #[tokio::test]
        async fn protocol_2_gets_only_the_preamble_of_3() {
            let (mut c, task) = serve(ServerAuth::new(Some(TOKEN.into())));
            c.write_all(b"LMSC\x02").await.unwrap();
            assert!(outcome(task).await.is_err());
            let mut rest = Vec::new();
            c.read_to_end(&mut rest).await.unwrap();
            assert_eq!(rest, b"LMSC\x03");
        }

        /// Up to the proof, as a client: the keys the client draws from the hello it sent.
        async fn proved(c: &mut DuplexStream) -> SessionKeys {
            let sn = challenged(c).await;
            let cn = crate::auth::new_nonce().unwrap();
            let sent = maced(TOKEN, &sn, &cn, "video", |_| {});
            send_hello(c, &sent).await;
            let f = read_frame(c).await.unwrap();
            assert_eq!(f.frame_type, FrameType::AuthProof);
            crate::crypt::derive(TOKEN, &sn, &cn, "video", &sent)
        }

        /// F49: after the proof both sides hold the same keys, and what the server sends next is
        /// sealed: it opens with the client's key, and the clear text is not on the pipe.
        #[tokio::test]
        async fn after_the_proof_the_stream_is_sealed_with_the_same_keys() {
            let (mut c, task) = serve(ServerAuth::new(Some(TOKEN.into())));
            let mine = proved(&mut c).await;
            let (_, theirs) = task.await.unwrap().unwrap();
            assert_eq!(mine, theirs);
            let (sr, mut sw) = tokio::io::duplex(4096);
            let mut w = SealedWriter::new(&mut sw, &theirs.server);
            w.write_frame(FrameType::ServerHello, 0, br#"{"ok":true,"output_name":"HEADLESS-9"}"#).await.unwrap();
            drop(w);
            drop(sw);
            let mut raw = Vec::new();
            let mut sr = sr;
            sr.read_to_end(&mut raw).await.unwrap();
            assert!(!raw.windows(10).any(|w| w == b"HEADLESS-9"));
            let mut r = SealedReader::new(std::io::Cursor::new(raw), &mine.server);
            let f = r.read_frame().await.unwrap();
            assert_eq!(f.frame_type, FrameType::ServerHello);
            // The server's key does not open what the client sends (one key per direction).
            assert_ne!(mine.server, mine.client);
        }

        /// R-F49 3: someone in the middle who changes the hello (the mode, the size) is refused
        /// before the server acts on any of it: the MAC covers the whole hello.
        #[tokio::test]
        async fn a_hello_changed_on_the_way_is_refused() {
            for change in ["mode", "size", "mac twice"] {
                let (mut c, task) = serve(ServerAuth::new(Some(TOKEN.into())));
                let sn = challenged(&mut c).await;
                let cn = crate::auth::new_nonce().unwrap();
                let sent = maced(TOKEN, &sn, &cn, "video", |_| {});
                let mut v: serde_json::Value = serde_json::from_slice(&sent).unwrap();
                match change {
                    "mode" => v["mode"] = serde_json::json!("mirror"),
                    "size" => v["width"] = serde_json::json!(3840),
                    _ => v["device_name"] = v["auth"]["mac"].clone(),
                }
                send_hello(&mut c, &serde_json::to_vec(&v).unwrap()).await;
                let f = read_frame(&mut c).await.unwrap();
                assert_eq!(f.frame_type, FrameType::ServerHello, "{change}");
                assert!(!serde_json::from_slice::<ServerHello>(&f.payload).unwrap().ok, "{change}");
                assert!(outcome(task).await.is_err(), "{change}");
            }
        }

        /// R-F49 1: before the proof, a hello that says it is big is refused from its header,
        /// with nothing of it held.
        #[tokio::test]
        async fn a_big_hello_is_refused_before_it_is_read() {
            let (mut c, task) = serve(ServerAuth::new(Some(TOKEN.into())));
            challenged(&mut c).await;
            let mut hdr = vec![FrameType::ClientHello as u8];
            hdr.extend_from_slice(&(16u32 * 1024 * 1024).to_be_bytes());
            hdr.extend_from_slice(&0u32.to_be_bytes());
            c.write_all(&hdr).await.unwrap();
            let err = outcome(task).await.unwrap_err();
            assert!(err.contains("exceeds"), "{err}");
        }

        /// A wrong token, a token sent in the clear, no proof, a proof for another channel or a
        /// reflected nonce: refused, and the server proves nothing.
        #[tokio::test]
        async fn without_a_proof_of_the_token_nothing_goes() {
            for case in ["wrong", "clear", "none", "channel", "reflected"] {
                let (mut c, task) = serve(ServerAuth::new(Some(TOKEN.into())));
                let sn = challenged(&mut c).await;
                let cn = if case == "reflected" { sn.clone() } else { crate::auth::new_nonce().unwrap() };
                let hello = match case {
                    "wrong" => maced("guess", &sn, &cn, "video", |_| {}),
                    "clear" => serde_json::to_vec(&serde_json::json!({
                        "token": TOKEN, "device_id": "tab", "device_name": "Tab", "width": 1, "height": 1
                    })).unwrap(),
                    "none" => hello_json(None, "video"),
                    "channel" => {
                        let mut h = maced(TOKEN, &sn, &cn, "input", |_| {});
                        let at = h.windows(7).position(|w| w == b"\"input\"").unwrap();
                        h.splice(at..at + 7, b"\"video\"".iter().copied());
                        h
                    }
                    _ => maced(TOKEN, &sn, &cn, "video", |_| {}),
                };
                send_hello(&mut c, &hello).await;
                let f = read_frame(&mut c).await.unwrap();
                assert_eq!(f.frame_type, FrameType::ServerHello, "{case}");
                let sh: ServerHello = serde_json::from_slice(&f.payload).unwrap();
                assert!(!sh.ok, "{case}");
                assert!(task.await.unwrap().is_err(), "{case}");
            }
        }

        /// The one-session token of a desktop offer works the same way, also on the input channel.
        #[tokio::test]
        async fn a_session_token_of_an_offer_proves_as_well() {
            let auth = ServerAuth::new(Some(TOKEN.into()));
            auth.register_session_token("offer-123".into()).await;
            let (mut c, task) = serve(auth);
            let sn = challenged(&mut c).await;
            let cn = crate::auth::new_nonce().unwrap();
            let hello = maced("offer-123", &sn, &cn, "input", |_| {});
            send_hello(&mut c, &hello).await;
            let f = read_frame(&mut c).await.unwrap();
            assert_eq!(f.frame_type, FrameType::AuthProof);
            let proof: AuthProof = serde_json::from_slice(&f.payload).unwrap();
            assert_eq!(proof.mac, proof_for("offer-123", &sn, &cn, "input", &hello));
            assert_eq!(task.await.unwrap().unwrap().0.channel.as_deref(), Some("input"));
        }
    }

    /// R-F49 1: handshakes at once are capped per address and in all, the loopback (the USB)
    /// keeps its own share, and a finished handshake gives its place back.
    #[test]
    fn the_gate_caps_handshakes_and_keeps_the_usb_its_share() {
        let gate = Gate::default();
        let lan: IpAddr = "192.168.0.50".parse().unwrap();
        let held: Vec<_> = (0..PENDING_PER_ADDRESS).map(|_| gate.admit(lan).unwrap()).collect();
        assert!(gate.admit(lan).is_none(), "one address over its share");
        let mut others = Vec::new();
        for i in 0..(PENDING_REMOTE - PENDING_PER_ADDRESS) {
            others.push(gate.admit(format!("10.0.{}.{}", i / 200, i % 200 + 1).parse().unwrap()).unwrap());
        }
        assert!(gate.admit("10.9.9.9".parse().unwrap()).is_none(), "the LAN share is full");
        assert!(gate.admit("127.0.0.1".parse().unwrap()).is_some(), "the USB still gets in");
        assert!(gate.admit("::ffff:127.0.0.1".parse().unwrap()).is_some());
        drop(held);
        assert!(gate.admit(lan).is_some(), "places come back");
        assert!(gate.admit("10.9.9.9".parse().unwrap()).is_some());
        drop(others);
        assert!(gate.per_address.lock().unwrap().is_empty());
    }

    #[test]
    fn video_path_mode_defaults_normal_and_parses_swenc_and_shm() {
        assert_eq!(parse_video_path_mode(None, None), VideoPathMode::Normal);
        assert_eq!(parse_video_path_mode(Some(""), Some("0")), VideoPathMode::Normal);
        assert_eq!(parse_video_path_mode(Some("off"), Some("1")), VideoPathMode::Off);
        assert_eq!(
            parse_video_path_mode(None, Some("1")),
            VideoPathMode::Software(SoftwareEncoderPref::Auto)
        );
        assert_eq!(
            parse_video_path_mode(None, Some("x264")),
            VideoPathMode::Software(SoftwareEncoderPref::X264)
        );
        assert_eq!(
            parse_video_path_mode(None, Some("openh264")),
            VideoPathMode::Software(SoftwareEncoderPref::OpenH264)
        );
        assert_eq!(
            parse_video_path_mode(Some("shm"), None),
            VideoPathMode::Software(SoftwareEncoderPref::Auto)
        );
    }

    #[test]
    fn monotonic_pts_advances_on_idle_replay_and_clamps_skew() {
        let t0 = Instant::now();
        let p0 = next_monotonic_pts_us(None, Some(10_000), t0);
        assert_eq!(p0, 10_000);

        // Idle replay 750 ms later advances PTS by elapsed time.
        let t1 = t0 + Duration::from_millis(750);
        let p1 = next_monotonic_pts_us(Some((p0, t0)), None, t1);
        assert_eq!(p1, 760_000);

        // Same-instant replay still advances by at least 1 us.
        let p2 = next_monotonic_pts_us(Some((p1, t1)), None, t1);
        assert_eq!(p2, 760_001);

        // Incoming frame slightly behind replayed PTS stays strictly monotonic.
        let p3 = next_monotonic_pts_us(Some((p2, t1)), Some(759_500), t1);
        assert_eq!(p3, 760_002);

        // Normal incoming frame ahead of previous PTS keeps its own timestamp.
        let p4 = next_monotonic_pts_us(Some((p3, t1)), Some(800_000), t1);
        assert_eq!(p4, 800_000);
    }

    #[test]
    fn match_pushed_pts_handles_drops_and_unknown_pts() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(1);
        let t2 = t0 + Duration::from_millis(2);
        let t3 = t0 + Duration::from_millis(3);
        let t4 = t0 + Duration::from_millis(4);
        let mut q = VecDeque::from([(100, t1), (200, t2), (300, t3), (400, t4)]);

        assert_eq!(match_pushed_pts(&mut q, 100), Some(t1));
        assert_eq!(q.len(), 3);

        // Simulate frame 200 dropped inside leaky appsrc: matching 300 discards 200 and aligns.
        assert_eq!(match_pushed_pts(&mut q, 300), Some(t3));
        assert_eq!(q.len(), 1);

        // Unknown PTS leaves remaining queue entries intact.
        assert_eq!(match_pushed_pts(&mut q, 999), None);
        assert_eq!(q.len(), 1);

        assert_eq!(match_pushed_pts(&mut q, 400), Some(t4));
        assert!(q.is_empty());
        assert_eq!(match_pushed_pts(&mut q, 500), None);
    }

    #[test]
    fn the_chosen_size_is_kept_without_losing_the_rest_of_sidecar_json() {
        let new = with_size("{}", 1920, 1200, 1.5).unwrap();
        let v: serde_json::Value = serde_json::from_str(&new).unwrap();
        assert_eq!(v["width"], 1920);
        assert_eq!(v["height"], 1200);
        assert_eq!(v["scale"], 1.5);
        let kept = with_size(r#"{"other": true, "width": 1280}"#, 2560, 1600, 2.0).unwrap();
        let v: serde_json::Value = serde_json::from_str(&kept).unwrap();
        assert_eq!(v["other"], true);
        assert_eq!(v["width"], 2560);
        assert_eq!(v["scale"], 2.0);
        assert!(with_size("", 1280, 800, 1.0).is_some(), "an empty opt-in file is {{}}");
        assert_eq!(with_size("[1, 2]", 1280, 800, 1.0), None, "not an object: left alone");
        assert_eq!(with_size("{not json", 1280, 800, 1.0), None);
    }

    #[test]
    fn keeping_the_size_keeps_the_mode_and_never_creates_the_opt_in() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lume-sidecar-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sidecar.json");

        assert_eq!(keep_size_in(&path, 1920, 1200, 1.5).unwrap(), KeptSize::NoOptIn);
        assert!(!path.exists(), "no opt-in file must ever be created");

        std::fs::write(&path, r#"{"other": 7}"#).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(keep_size_in(&path, 1920, 1200, 1.5).unwrap(), KeptSize::Written);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!((v["other"].as_i64(), v["width"].as_i64()), (Some(7), Some(1920)));

        std::fs::write(&path, "[1]").unwrap();
        assert_eq!(keep_size_in(&path, 1280, 800, 1.0).unwrap(), KeptSize::NotAnObject);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[1]");

        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 1, "no temporary file left behind: {left:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// R-F62b: a connection refused for coming the other way (Wi-Fi, the device set to the
    /// cable) leaves the session that is on alone; one that may come takes its place.
    #[tokio::test(start_paused = true)]
    async fn a_connection_the_wrong_way_leaves_the_session_on_alone() {
        use crate::transport::{Transport, TransportChoice};
        let slot = ActiveCancelSlot::default();
        let before = take_over("tab", None, Transport::Usb, &slot).await.expect("nobody on");
        let on_stop = before.stop.clone();
        let cable = Some(TransportChoice { transport: Transport::Usb, changed_at_ms: 5 });

        let refused = take_over("tab", cable, Transport::Wifi, &slot).await;
        assert!(refused.is_err(), "refused over Wi-Fi");
        assert!(!on_stop.load(Ordering::Relaxed), "the session on was not stopped");
        let kept = slot.lock().await.on.as_ref().map(|on| Arc::ptr_eq(&on.stop, &on_stop));
        assert_eq!(kept, Some(true), "still the one to stop next");

        let turn = take_over("tab", cable, Transport::Usb, &slot).await.expect("by the cable");
        let taken = turn.stop.clone();
        assert!(on_stop.load(Ordering::Relaxed), "the one before is stopped");
        let now = slot.lock().await.on.as_ref().map(|on| Arc::ptr_eq(&on.stop, &taken));
        assert_eq!(now, Some(true), "the new one is the one to stop next");

        // No choice (an app of before) or automatic: any way takes the place.
        assert!(take_over("tab", None, Transport::Wifi, &slot).await.is_ok());
        let auto = Some(TransportChoice { transport: Transport::Auto, changed_at_ms: 9 });
        assert!(take_over("tab", auto, Transport::Wifi, &slot).await.is_ok());
    }

    async fn opens(device: &str, slot: &ActiveCancelSlot) -> Result<Turn, &'static str> {
        take_over(device, None, crate::transport::Transport::Wifi, slot).await
    }

    /// Two devices with the Sidecar open do not take the place from each other for ever: the app
    /// that comes back by itself is told once, and opening it by hand takes the place.
    #[tokio::test(start_paused = true)]
    async fn the_device_that_lost_its_place_is_told_once() {
        let slot = ActiveCancelSlot::default();
        let phone = opens("phone", &slot).await.unwrap();
        let tab = opens("tab", &slot).await.expect("the last one opened has the place");
        assert!(phone.stop.load(Ordering::Relaxed));

        assert_eq!(opens("phone", &slot).await.err().unwrap(), ANOTHER_DEVICE);
        assert!(!tab.stop.load(Ordering::Relaxed), "the one on goes on");

        let phone = opens("phone", &slot).await.expect("opened again by hand");
        assert!(tab.stop.load(Ordering::Relaxed));
        assert_eq!(opens("tab", &slot).await.err().unwrap(), ANOTHER_DEVICE);
        assert!(!phone.stop.load(Ordering::Relaxed));
    }

    /// One device whose link dropped comes back, noticed here (its session over) or not.
    #[tokio::test(start_paused = true)]
    async fn a_device_alone_always_comes_back() {
        let slot = ActiveCancelSlot::default();
        let mut unnoticed = Vec::new();
        for _ in 0..3 {
            unnoticed.push(opens("phone", &slot).await.expect("back"));
            assert!(!unnoticed.last().unwrap().stop.load(Ordering::Relaxed));
        }
        slot.lock().await.on.as_ref().unwrap().stop.store(true, Ordering::Relaxed);
        assert!(opens("phone", &slot).await.is_ok());
    }

    /// The other one gone, or a long time after, nobody is turned away.
    #[tokio::test(start_paused = true)]
    async fn losing_the_place_is_forgotten() {
        let slot = ActiveCancelSlot::default();
        let _phone = opens("phone", &slot).await.unwrap();
        drop(opens("tab", &slot).await.unwrap());
        let _phone = opens("phone", &slot).await.expect("the tablet is gone");

        let _tab = opens("tab", &slot).await.unwrap();
        tokio::time::advance(OUSTED_FOR).await;
        assert!(opens("phone", &slot).await.is_ok(), "too long ago to be the app by itself");
    }

    /// A device that closes and opens again at once: the one before is ending by itself, stopped
    /// already, and has not let go of `sidecar.sock`. The new one goes on only when it has.
    #[tokio::test(start_paused = true)]
    async fn the_next_session_waits_for_the_one_before_to_let_go() {
        let slot = ActiveCancelSlot::default();
        let before = opens("tab", &slot).await.unwrap();
        before.stop.store(true, Ordering::Relaxed);
        let began = tokio::time::Instant::now();
        let ends = async {
            tokio::time::sleep(Duration::from_millis(40)).await;
            drop(before);
        };
        let (next, ()) = tokio::join!(opens("tab", &slot), ends);
        let _next = next.unwrap();
        assert!((40..60).contains(&began.elapsed().as_millis()), "{:?}", began.elapsed());

        // One that never ends does not hold the next for ever.
        let began = tokio::time::Instant::now();
        let last = opens("tab", &slot).await.unwrap();
        assert!(began.elapsed() < TO_LET_GO + Duration::from_millis(10));
        assert!(!last.stop.load(Ordering::Relaxed));
    }
}
