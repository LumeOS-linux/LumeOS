//! The Sidecar over the relay, for a device away from home and without a tailnet.
//!
//! The device asks for a meeting on the Lume Connect bus; `lumed`, which has the devices' keys,
//! checks that the device wrote it and hands it over here ([`listen`]). Both ends then open a
//! stream session at the relay, which joins them, and the Sidecar's own protocol goes through it
//! with the pair's key in the token's place (`auth::relay_secret`): the relay carries what it
//! cannot read. One connection for everything, both ways.

use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lume_protocol::relay_use::RelayUse;
use lume_protocol::{SIDECAR_MEET_SOCKET, SidecarMeet, SidecarMeeting};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};
use tokio::net::UnixListener;
use tokio::sync::{Semaphore, mpsc};
use tokio_tungstenite::tungstenite::Message as Frame;
use tracing::{debug, info, warn};

/// The relay gives up on whoever waits alone after 15 s.
const MEET: Duration = Duration::from_secs(16);
/// The device sends something every second.
const SILENT: Duration = Duration::from_secs(10);
/// Little, so a long picture does not hold back what comes after it in the relay.
const CHUNK: usize = 16 * 1024;
/// Meetings on their way at once.
const MEETINGS: usize = 4;
const COUNT_EVERY: Duration = Duration::from_secs(5);

/// The relay `lumed` uses too, and the token that opens it.
#[derive(Clone)]
pub struct Relay {
    pub url: String,
    pub token: String,
}

/// A device met at the relay, still to prove itself.
pub struct Relayed {
    pub device: String,
    pub key: [u8; 32],
    pub reader: ReadHalf<DuplexStream>,
    pub writer: WriteHalf<DuplexStream>,
    /// Set once the month's allowance is spent.
    pub spent: Arc<AtomicBool>,
}

fn socket_path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(dir).join(SIDECAR_MEET_SOCKET))
}

/// Takes the meetings `lumed` hands over and goes to them, until the process ends.
pub async fn listen(relay: Relay, met: mpsc::Sender<Relayed>) -> io::Result<()> {
    let path = socket_path().ok_or_else(|| io::Error::other("no XDG_RUNTIME_DIR"))?;
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    info!("devices away from home may meet this Sidecar at the relay");
    let places = Arc::new(Semaphore::new(MEETINGS));
    loop {
        let (said, _) = listener.accept().await?;
        let Ok(place) = places.clone().try_acquire_owned() else {
            warn!("too many meetings at once: one left out");
            continue;
        };
        let (relay, met) = (relay.clone(), met.clone());
        tokio::spawn(async move {
            let mut raw = Vec::new();
            let mut said = said.take(4096);
            let read = said.read_to_end(&mut raw);
            let asked = match tokio::time::timeout(Duration::from_secs(2), read).await {
                Ok(Ok(_)) => serde_json::from_slice::<SidecarMeeting>(&raw).ok(),
                _ => None,
            };
            let Some(asked) = asked else {
                return warn!("a meeting that does not read");
            };
            let device = asked.device.clone();
            match meet(&relay, asked, RelayUse::of_the_person()).await {
                Ok(relayed) => {
                    drop(place);
                    let _ = met.send(relayed).await;
                }
                Err(e) => warn!(%device, error = %e, "did not meet the device at the relay"),
            }
        });
    }
}

/// Joins the stream session of `asked` and waits for the device there.
pub async fn meet(relay: &Relay, asked: SidecarMeeting, relay_use: Option<RelayUse>) -> Result<Relayed, String> {
    if !SidecarMeet::is_session(&asked.session) {
        return Err("no session id".into());
    }
    let key: [u8; 32] =
        hex::decode(&asked.key).ok().and_then(|k| k.try_into().ok()).ok_or("no key of the pair")?;
    let door = hex::encode(lume_secure::hmac_sha256(&key, SidecarMeet::door(&asked.session).as_bytes()));
    // The one the rest of LumeOS has; set already in a process that made a connection before.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let _ = provider.install_default();

    let join = async {
        let (mut ws, _) = tokio_tungstenite::connect_async_with_config(&relay.url, None, true)
            .await
            .map_err(|e| e.to_string())?;
        let join = serde_json::json!({ "type": "stream_join", "token": relay.token, "session": asked.session, "peer_key": door, "v": 2 });
        ws.send(Frame::text(join.to_string())).await.map_err(|e| e.to_string())?;
        loop {
            match ws.next().await.ok_or("the relay closed")?.map_err(|e| e.to_string())? {
                Frame::Text(text) if text.contains("stream_ready") => return Ok(ws),
                Frame::Text(text) if text.contains("\"error\"") => return Err(format!("the relay: {text}")),
                Frame::Close(_) => return Err("the relay closed".into()),
                _ => {}
            }
        }
    };
    let ws = tokio::time::timeout(MEET, join).await.map_err(|_| "the device did not come".to_string())??;
    info!(device = %asked.device, "met the device at the relay");

    let (ours, theirs) = tokio::io::duplex(CHUNK);
    let (reader, writer) = tokio::io::split(ours);
    let spent = Arc::new(AtomicBool::new(false));
    let carried = Arc::new(AtomicU64::new(0));
    let told = spent.clone();
    let relay_use = relay_use.map(Arc::new);
    tokio::spawn(async move {
        tokio::select! {
            () = carry(ws, theirs, &carried) => {}
            () = count(relay_use.clone(), &carried, &told) => {}
        }
        if let Some(u) = relay_use {
            add(u, carried.swap(0, Ordering::Relaxed), told).await;
        }
        debug!("left the relay");
    });
    Ok(Relayed { device: asked.device, key, reader, writer, spent })
}

/// Both ways, until either ends or the device is silent.
async fn carry<S>(ws: tokio_tungstenite::WebSocketStream<S>, local: DuplexStream, carried: &AtomicU64)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut out, mut frames) = ws.split();
    let (mut from, mut to) = tokio::io::split(local);
    let up = async {
        let mut buf = vec![0; CHUNK];
        while let Ok(n @ 1..) = from.read(&mut buf).await {
            carried.fetch_add(n as u64, Ordering::Relaxed);
            if out.send(Frame::binary(buf[..n].to_vec())).await.is_err() {
                break;
            }
        }
        let _ = out.close().await;
    };
    let down = async {
        while let Ok(Some(Ok(frame))) = tokio::time::timeout(SILENT, frames.next()).await {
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
    tokio::select! {
        () = up => {}
        () = down => {}
    }
}

/// Writes down what was carried, every so often, and says so when the month's marks are reached.
async fn count(relay_use: Option<Arc<RelayUse>>, carried: &AtomicU64, spent: &Arc<AtomicBool>) {
    let Some(relay_use) = relay_use else {
        return std::future::pending().await;
    };
    // At once: the month may be spent already.
    add(relay_use.clone(), 0, spent.clone()).await;
    loop {
        tokio::time::sleep(COUNT_EVERY).await;
        let more = carried.swap(0, Ordering::Relaxed);
        if more > 0 {
            add(relay_use.clone(), more, spent.clone()).await;
        }
    }
}

/// Off the threads that carry the picture: it waits for the disk. Once begun it ends, whoever waits.
async fn add(relay_use: Arc<RelayUse>, carried: u64, spent: Arc<AtomicBool>) {
    let _ = tokio::task::spawn_blocking(move || add_now(&relay_use, carried, &spent)).await;
}

fn add_now(relay_use: &RelayUse, carried: u64, spent: &AtomicBool) {
    let month = lume_protocol::relay_use::month(std::time::SystemTime::now());
    match relay_use.add(&month, carried) {
        Ok(now) => {
            spent.store(now.spent(), Ordering::Relaxed);
            let gb = now.allowance / 1_000_000_000;
            match now.tell {
                Some(100) => crate::server::tell_pc(
                    "Limite da internet do mês atingido",
                    &format!("O Sidecar e o Espelho já usaram {gb} GB pela VPS. Fora de casa, a imagem fica mais simples até o mês virar."),
                ),
                Some(_) => crate::server::tell_pc(
                    "70% da internet do mês usada",
                    &format!("O Sidecar e o Espelho podem usar {gb} GB por mês pela VPS."),
                ),
                None => {}
            }
        }
        Err(e) => warn!(error = %e, "the use of the relay was not written down"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth;
    use crate::crypt::{SealedReader, SealedWriter, SessionKeys, derive};
    use crate::protocol::{AuthChallenge, AuthProof, FrameType, read_frame_up_to, write_frame, write_preamble};
    use crate::server::{ServerAuth, handshake};
    use tokio::io::{AsyncRead, AsyncWrite};
    use tokio::net::TcpListener;

    const TOKEN: &str = "the token the relay has";
    const KEY: [u8; 32] = [7; 32];

    async fn a_relay() -> Relay {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(lume_relay::run_server(listener, TOKEN.into()));
        Relay { url, token: TOKEN.into() }
    }

    fn asked(session: &str) -> SidecarMeeting {
        SidecarMeeting { device: "s22".into(), session: session.into(), key: hex::encode(KEY) }
    }

    /// The device's side, as the app has it. `secret`: what it proves itself with, of the points.
    async fn device<S: AsyncRead + AsyncWrite>(
        way: S,
        id: &str,
        secret: impl Fn(&[u8; 32], &[u8], &[u8]) -> String,
    ) -> Option<(ReadHalf<S>, WriteHalf<S>, SessionKeys)> {
        let (mut r, mut w) = tokio::io::split(way);
        write_preamble(&mut w).await.ok()?;
        w.flush().await.ok()?;
        crate::protocol::read_preamble_version(&mut r).await.ok()?;
        let challenge = read_frame_up_to(&mut r, 65536).await.ok()?;
        let challenge: AuthChallenge = serde_json::from_slice(&challenge.payload).unwrap();
        let theirs = hex::decode(challenge.point.expect("a point, over the relay")).unwrap();
        let ephemeral = lume_secure::Ephemeral::new().unwrap();
        let ours = ephemeral.public;
        let shared = ephemeral.agree(&theirs).unwrap();
        let secret = secret(&shared, &theirs, &ours);
        let nonce = auth::new_nonce().unwrap();
        let hello = serde_json::json!({
            "device_id": id, "device_name": "S22", "width": 1280, "height": 720,
            "auth": { "nonce": nonce, "mac": auth::MAC_PLACEHOLDER, "point": hex::encode(ours) },
        })
        .to_string();
        let digest = auth::hello_digest(hello.as_bytes());
        let mac = auth::client_mac(&secret, &challenge.nonce, &nonce, "video", &digest);
        let hello = hello.replace(auth::MAC_PLACEHOLDER, &mac);
        write_frame(&mut w, FrameType::ClientHello, 0, hello.as_bytes()).await.ok()?;
        w.flush().await.ok()?;
        let proof = read_frame_up_to(&mut r, 65536).await.ok()?;
        if proof.frame_type != FrameType::AuthProof {
            return None;
        }
        let proof: AuthProof = serde_json::from_slice(&proof.payload).unwrap();
        assert_eq!(proof.mac, auth::server_mac(&secret, &challenge.nonce, &nonce, "video", &digest));
        let keys = derive(&secret, &challenge.nonce, &nonce, "video", hello.as_bytes());
        Some((r, w, keys))
    }

    fn with_key(key: [u8; 32]) -> impl Fn(&[u8; 32], &[u8], &[u8]) -> String {
        move |shared, theirs, ours| auth::relay_secret(&key, shared, theirs, ours)
    }

    #[tokio::test]
    async fn a_device_met_at_the_relay_talks_sealed_both_ways() {
        let relay = a_relay().await;
        let dir = std::env::temp_dir().join(format!("lume-relay-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let session = "a1".repeat(16);
        // The device's end is the same bridge: it is only bytes.
        let (host, phone) = tokio::join!(
            meet(&relay, asked(&session), Some(RelayUse::at(&dir, &dir))),
            meet(&relay, asked(&session), None),
        );
        let (mut host, phone) = (host.unwrap(), phone.unwrap());
        assert_eq!((host.device.as_str(), host.key), ("s22", KEY));

        let auth = ServerAuth::of_pair("s22".into(), KEY);
        let phone_way = phone.reader.unsplit(phone.writer);
        let (served, came) = tokio::join!(
            handshake(&mut host.reader, &mut host.writer, &auth),
            device(phone_way, "s22", with_key(KEY)),
        );
        let (hello, keys) = served.unwrap();
        assert_eq!(hello.device_id, "s22");
        let (r, w, theirs) = came.unwrap();
        assert!(keys == theirs);

        let mut out = SealedWriter::new(host.writer, &keys.server);
        let mut seen = SealedReader::new(r, &theirs.server);
        let picture: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
        let (sent, got) = tokio::join!(out.write_video_au(5, 1, 1, &picture), seen.read_frame());
        sent.unwrap();
        assert_eq!(got.unwrap().payload[12..], picture);
        let mut touch = SealedWriter::new(w, &theirs.client);
        let mut heard = SealedReader::new(host.reader, &keys.client);
        touch.write_frame(FrameType::Ack, 0, &7u64.to_be_bytes()).await.unwrap();
        assert_eq!(heard.read_frame().await.unwrap().payload, 7u64.to_be_bytes());

        // Gone, and what went through is written down, twice what this end saw.
        drop((out, heard, touch, seen));
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let kept = std::fs::read_to_string(dir.join("relay-use.json")).unwrap_or_default();
            let kept: serde_json::Value = serde_json::from_str(&kept).unwrap_or_default();
            if kept["bytes"].as_u64() > Some(600_000) {
                std::fs::remove_dir_all(&dir).unwrap();
                return;
            }
        }
        panic!("the use of the relay was not written down");
    }

    #[tokio::test]
    async fn over_the_relay_the_token_opens_nothing() {
        let try_with = async |id: &str, secret: &dyn Fn(&[u8; 32], &[u8], &[u8]) -> String| {
            let (ours, theirs) = tokio::io::duplex(65536);
            let (mut r, mut w) = tokio::io::split(ours);
            // The token is there as well: it must not be looked at.
            let mut auth = ServerAuth::of_pair("s22".into(), KEY);
            auth.master_token = Some(TOKEN.into());
            let (served, came) = tokio::join!(handshake(&mut r, &mut w, &auth), device(theirs, id, secret));
            assert_eq!(served.is_ok(), came.is_some());
            came.is_some()
        };
        assert!(try_with("s22", &with_key(KEY)).await);
        assert!(!try_with("s22", &|_, _, _| TOKEN.into()).await);
        assert!(!try_with("s22", &with_key([8; 32])).await);
        // Another device, with this one's key.
        assert!(!try_with("tab", &with_key(KEY)).await);
        // Somebody in the middle changed the points.
        assert!(!try_with("s22", &|shared, theirs, _| auth::relay_secret(&KEY, shared, theirs, &[4; 65])).await);
    }

    #[tokio::test]
    async fn with_another_key_nobody_meets_at_the_relay() {
        let relay = a_relay().await;
        let session = "a1".repeat(16);
        let other = SidecarMeeting { key: hex::encode([8; 32]), ..asked(&session) };
        let late = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            meet(&relay, other, None).await.err()
        };
        // The one who waits is not disturbed, and meets who has the key.
        let true_one = async {
            tokio::time::sleep(Duration::from_millis(600)).await;
            meet(&relay, asked(&session), None).await.is_ok()
        };
        let (host, refused, met) = tokio::join!(meet(&relay, asked(&session), None), late, true_one);
        assert!(refused.unwrap().contains("unauthorized"));
        assert!(host.is_ok() && met);
    }

    /// The same vector is in the app (`SidecarRelayTest`).
    #[test]
    fn the_key_of_the_session_is_the_same_as_the_apps() {
        let door = lume_secure::hmac_sha256(&KEY, SidecarMeet::door(&"a1".repeat(16)).as_bytes());
        assert_eq!(hex::encode(door), "fd2d0683496df0ad02b6920258a25b2533d0263689231448d83b9e52c13df0e2");
    }

    #[tokio::test]
    async fn a_meeting_without_a_session_or_a_key_goes_nowhere() {
        let relay = Relay { url: "ws://127.0.0.1:1".into(), token: TOKEN.into() };
        assert!(meet(&relay, asked("short"), None).await.is_err());
        let no_key = SidecarMeeting { key: "00".into(), ..asked(&"a1".repeat(16)) };
        assert!(meet(&relay, no_key, None).await.is_err());
        assert!(meet(&relay, asked(&"a1".repeat(16)), None).await.is_err());
    }
}
