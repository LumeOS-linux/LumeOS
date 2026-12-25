use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lume_protocol::{Message, PeerInfo, parse_error};
use serde::Deserialize;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, RwLock, Semaphore, mpsc, oneshot};
use tokio::time::interval;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tracing::{debug, info, warn};

const PING_INTERVAL_SECS: u64 = 25;
const HELLO_TIMEOUT_SECS: u64 = 10;
const STREAM_JOIN_TIMEOUT_SECS: u64 = 15;
/// How many may be connected, and how many of them may not have said yet who they are.
const MAX_CONNECTIONS: usize = 512;
const MAX_STRANGERS: usize = 64;
/// The longest frame, and the longest message: lume-mirror's records are no longer.
const MAX_FRAME: usize = (16 << 20) + 64;
/// See [`StreamJoinFrame::v`].
const COUNTS: u32 = 2;
/// A key of a session has 64 digits.
const MIN_PEER_KEY: usize = 32;

#[derive(Deserialize)]
struct StreamJoinFrame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    token: String,
    session: String,
    /// The key of the session: whoever opens it, with the token, says it, and only who has it comes
    /// in. A phone joins its lume-mirror session with it and never hears of the token.
    #[serde(default)]
    peer_key: Option<String>,
    /// Of whoever opens it: 2 from the programs that count what they send through here against the
    /// month's allowance (`relay_use` of `lume-protocol`). Those of before are not let in.
    #[serde(default)]
    v: u32,
}

/// The first one of a stream session, waiting for the other.
struct StreamWaiter {
    peer_key: String,
    tx: oneshot::Sender<WebSocketStream<TcpStream>>,
}

impl StreamWaiter {
    fn admits(&self, key: &str) -> bool {
        constant_time_eq(self.peer_key.as_bytes(), key.as_bytes())
    }
}

/// Who comes to a stream session.
enum Place {
    First(oneshot::Receiver<WebSocketStream<TcpStream>>),
    Second(StreamWaiter),
}

#[derive(Clone)]
pub struct RelayState {
    token: Arc<String>,
    peers: Arc<RwLock<HashMap<String, ConnectedPeer>>>,
    streams: Arc<RwLock<HashMap<String, StreamWaiter>>>,
    next_conn_id: Arc<AtomicU64>,
}

struct ConnectedPeer {
    conn_id: u64,
    info: PeerInfo,
    tx: mpsc::UnboundedSender<WsMessage>,
}

impl RelayState {
    pub fn new(token: String) -> Self {
        Self {
            token: Arc::new(token),
            peers: Arc::new(RwLock::new(HashMap::new())),
            streams: Arc::new(RwLock::new(HashMap::new())),
            next_conn_id: Arc::new(AtomicU64::new(1)),
        }
    }

    async fn snapshot_online(&self) -> Vec<PeerInfo> {
        let peers = self.peers.read().await;
        let mut list: Vec<PeerInfo> = peers.values().map(|p| p.info.clone()).collect();
        list.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        list
    }

    async fn broadcast_devices(&self) {
        let msg = Message::Devices {
            online: self.snapshot_online().await,
        };
        if let Ok(raw) = serde_json::to_string(&msg) {
            let peers = self.peers.read().await;
            for peer in peers.values() {
                let _ = peer.tx.send(WsMessage::Text(raw.clone().into()));
            }
        }
    }

    async fn route(&self, sender_id: &str, mut msg: Message) {
        msg.stamp_from(sender_id);
        let Ok(raw) = serde_json::to_string(&msg) else {
            return;
        };
        let peers = self.peers.read().await;
        if let Some(target_id) = msg.target() {
            if let Some(target) = peers.get(target_id) {
                let _ = target.tx.send(WsMessage::Text(raw.into()));
            } else if let Some(rid) = msg.request_id() {
                // Fast-fail RPC requests when target device is offline.
                if let Some(sender) = peers.get(sender_id) {
                    let err = Message::Error {
                        code: "peer_offline".into(),
                        msg: format!("target '{target_id}' is offline (rid={rid})"),
                    };
                    if let Ok(err_raw) = serde_json::to_string(&err) {
                        let _ = sender.tx.send(WsMessage::Text(err_raw.into()));
                    }
                }
            }
        } else {
            for (id, peer) in peers.iter() {
                if id != sender_id {
                    let _ = peer.tx.send(WsMessage::Text(raw.clone().into()));
                }
            }
        }
    }
}

pub async fn run_server(listener: TcpListener, token: String) -> std::io::Result<()> {
    serve(listener, token, MAX_CONNECTIONS, MAX_STRANGERS).await
}

async fn serve(
    listener: TcpListener,
    token: String,
    connections: usize,
    strangers: usize,
) -> std::io::Result<()> {
    let state = RelayState::new(token);
    let connections = Arc::new(Semaphore::new(connections));
    let strangers = Arc::new(Semaphore::new(strangers));
    loop {
        let (stream, addr) = listener.accept().await?;
        // Closed at once: who belongs here tries again.
        let (Ok(connection), Ok(stranger)) = (
            connections.clone().try_acquire_owned(),
            strangers.clone().try_acquire_owned(),
        ) else {
            warn!(%addr, "too many connections");
            continue;
        };
        let _ = stream.set_nodelay(true);
        let state = state.clone();
        tokio::spawn(async move {
            let _connection = connection;
            if let Err(e) = handle_connection(stream, addr, state, stranger).await {
                debug!(%addr, error = %e, "connection closed");
            }
        });
    }
}

async fn handle_connection(
    stream: TcpStream,
    addr: SocketAddr,
    state: RelayState,
    stranger: OwnedSemaphorePermit,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME));
    // First frame MUST be Hello or stream_join with valid token within timeout.
    let hello = async {
        let mut ws = tokio_tungstenite::accept_async_with_config(stream, Some(config)).await?;
        let first = ws.next().await.ok_or("closed before hello")??;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>((ws, first))
    };
    let (ws, first) = tokio::time::timeout(Duration::from_secs(HELLO_TIMEOUT_SECS), hello)
        .await
        .map_err(|_| "hello timeout")??;

    let first_text = match first {
        WsMessage::Text(t) => t.to_string(),
        _ => return Err("expected text hello/stream_join frame".into()),
    };

    // Fast path: high-throughput binary stream rendezvous (`{"type":"stream_join", ...}`).
    if let Ok(join) = serde_json::from_str::<StreamJoinFrame>(&first_text)
        && join.kind == "stream_join"
    {
        return handle_stream_join(ws, addr, state, join, stranger).await;
    }

    let (mut ws_tx, mut ws_rx) = ws.split();

    let (device_id, info) = match serde_json::from_str::<Message>(&first_text)? {
        Message::Hello {
            token,
            device_id,
            name,
            role,
            capabilities,
            ..
        } => {
            if !constant_time_eq(token.as_bytes(), state.token.as_bytes()) {
                let err = serde_json::to_string(&Message::Error {
                    code: "unauthorized".into(),
                    msg: "invalid token".into(),
                })?;
                let _ = ws_tx.send(WsMessage::Text(err.into())).await;
                return Err("invalid token".into());
            }
            if device_id.trim().is_empty() {
                return Err("empty device_id".into());
            }
            let info = PeerInfo {
                device_id: device_id.clone(),
                name,
                role,
                capabilities,
                paused: false,
            };
            (device_id, info)
        }
        _ => return Err("first frame must be hello".into()),
    };

    drop(stranger);
    let conn_id = state.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::unbounded_channel::<WsMessage>();

    // Register peer — immediately evicting any stale/zombie connection with the same device_id!
    {
        let mut peers = state.peers.write().await;
        if let Some(old) = peers.insert(
            device_id.clone(),
            ConnectedPeer {
                conn_id,
                info,
                tx: tx.clone(),
            },
        ) {
            warn!(%device_id, old_conn = old.conn_id, new_conn = conn_id, "replacing stale session");
            let _ = old.tx.send(WsMessage::Close(None));
        }
    }

    info!(%device_id, %addr, conn_id, "peer connected");

    // Send welcome with current online list and notify everyone else.
    let welcome = Message::Welcome {
        peer_id: "lume-relay".into(),
        online: state.snapshot_online().await,
    };
    let _ = tx.send(WsMessage::Text(serde_json::to_string(&welcome)?.into()));
    state.broadcast_devices().await;

    // Writer task + periodic keepalive ping.
    let write_task = tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(PING_INTERVAL_SECS));
        ticker.tick().await;
        loop {
            tokio::select! {
                maybe_msg = rx.recv() => {
                    match maybe_msg {
                        Some(WsMessage::Close(frame)) => {
                            let _ = ws_tx.send(WsMessage::Close(frame)).await;
                            break;
                        }
                        Some(msg) => {
                            if ws_tx.send(msg).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                _ = ticker.tick() => {
                    let ping = Message::Ping { ts: chrono::Utc::now().timestamp_millis() };
                    if let Ok(raw) = serde_json::to_string(&ping)
                        && ws_tx.send(WsMessage::Text(raw.into())).await.is_err() {
                            break;
                        }
                }
            }
        }
    });

    // Reader loop.
    while let Some(frame) = ws_rx.next().await {
        match frame {
            Ok(WsMessage::Text(text)) => match serde_json::from_str::<Message>(&text) {
                Ok(Message::Ping { ts }) => {
                    if let Ok(raw) = serde_json::to_string(&Message::Pong { ts }) {
                        let _ = tx.send(WsMessage::Text(raw.into()));
                    }
                }
                Ok(Message::Pong { .. }) => {}
                Ok(Message::Hello { .. }) => {}
                Ok(msg) => state.route(&device_id, msg).await,
                Err(e) => warn!(%device_id, error = %parse_error(&e), "invalid message json"),
            },
            Ok(WsMessage::Ping(payload)) => {
                let _ = tx.send(WsMessage::Pong(payload));
            }
            Ok(WsMessage::Close(_)) => break,
            Ok(_) => {}
            Err(e) => {
                debug!(%device_id, error = %e, "ws read error");
                break;
            }
        }
    }

    write_task.abort();

    // Only remove from map if we are still the active connection for this device_id.
    let removed = {
        let mut peers = state.peers.write().await;
        if peers.get(&device_id).is_some_and(|p| p.conn_id == conn_id) {
            peers.remove(&device_id);
            true
        } else {
            false
        }
    };

    if removed {
        info!(%device_id, conn_id, "peer disconnected");
        state.broadcast_devices().await;
    }

    Ok(())
}

async fn handle_stream_join(
    mut ws: WebSocketStream<TcpStream>,
    addr: SocketAddr,
    state: RelayState,
    join: StreamJoinFrame,
    stranger: OwnedSemaphorePermit,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let session = join.session.trim().to_string();
    let trusted = constant_time_eq(join.token.as_bytes(), state.token.as_bytes());
    // Nobody meets anybody without the key of the session, the token or not: both make it from the
    // key they agreed on over the cable, which is not known here.
    let key = join.peer_key.filter(|key| key.len() >= MIN_PEER_KEY);
    // ASCII: it is cut for the log.
    let is_name = (12..=128).contains(&session.len()) && session.is_ascii();
    let place = match key {
        Some(key) if is_name => {
            // One look for both: of two that come together, one waits and the other finds it.
            let mut map = state.streams.write().await;
            match map.get(&session).map(|waiter| waiter.admits(&key)) {
                Some(true) => map.remove(&session).map(Place::Second),
                // Who waits keeps waiting.
                Some(false) => None,
                None if trusted && join.v >= COUNTS => {
                    let (tx, rx) = oneshot::channel::<WebSocketStream<TcpStream>>();
                    map.insert(session.clone(), StreamWaiter { peer_key: key, tx });
                    Some(Place::First(rx))
                }
                None => None,
            }
        }
        _ => None,
    };
    let Some(place) = place else {
        let said = if trusted && !is_name {
            r#"{"type":"error","code":"invalid_session","msg":"session id length invalid"}"#
        } else {
            r#"{"type":"error","code":"unauthorized","msg":"no key of this session"}"#
        };
        let _ = ws.send(WsMessage::Text(said.into())).await;
        return Err("stream_join refused".into());
    };
    drop(stranger);
    let rx = match place {
        // Hand off our WebSocket directly to the first peer's bridge task.
        Place::Second(waiter) => {
            return waiter.tx.send(ws).map_err(|_| "stream session peer vanished before bridge".into());
        }
        // Wait up to STREAM_JOIN_TIMEOUT_SECS.
        Place::First(rx) => rx,
    };
    info!(%addr, session_prefix = &session[..8], "stream peer waiting for rendezvous");

    let mut peer_ws = match tokio::time::timeout(Duration::from_secs(STREAM_JOIN_TIMEOUT_SECS), rx)
        .await
    {
        Ok(Ok(p)) => p,
        _ => {
            let mut map = state.streams.write().await;
            map.remove(&session);
            let _ = ws
                .send(WsMessage::Text(
                    r#"{"type":"error","code":"timeout","msg":"stream peer timed out"}"#.into(),
                ))
                .await;
            return Err("stream rendezvous timed out".into());
        }
    };

    // Both peers matched — notify both and bridge binary frames with zero extra overhead!
    let ready = WsMessage::Text(r#"{"type":"stream_ready"}"#.into());
    let _ = ws.send(ready.clone()).await;
    let _ = peer_ws.send(ready).await;
    info!(session_prefix = &session[..8], "binary stream bridge active");

    let (mut a_tx, mut a_rx) = ws.split();
    let (mut b_tx, mut b_rx) = peer_ws.split();

    let a_to_b = async {
        while let Some(Ok(frame)) = a_rx.next().await {
            match frame {
                WsMessage::Binary(_) | WsMessage::Text(_) | WsMessage::Ping(_) | WsMessage::Pong(_) => {
                    if b_tx.send(frame).await.is_err() {
                        break;
                    }
                }
                WsMessage::Close(_) => {
                    let _ = b_tx.send(WsMessage::Close(None)).await;
                    break;
                }
                _ => {}
            }
        }
    };

    let b_to_a = async {
        while let Some(Ok(frame)) = b_rx.next().await {
            match frame {
                WsMessage::Binary(_) | WsMessage::Text(_) | WsMessage::Ping(_) | WsMessage::Pong(_) => {
                    if a_tx.send(frame).await.is_err() {
                        break;
                    }
                }
                WsMessage::Close(_) => {
                    let _ = a_tx.send(WsMessage::Close(None)).await;
                    break;
                }
                _ => {}
            }
        }
    };

    tokio::select! {
        _ = a_to_b => {}
        _ = b_to_a => {}
    }

    info!(session_prefix = &session[..8], "binary stream bridge closed");
    Ok(())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_protocol::{ClipKind, DeviceRole, content_hash};

    async fn connect_peer(
        addr: SocketAddr,
        token: &str,
        device_id: &str,
        role: DeviceRole,
    ) -> (
        futures_util::stream::SplitSink<
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
            WsMessage,
        >,
        futures_util::stream::SplitStream<
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
        >,
    ) {
        let url = format!("ws://{addr}");
        let (ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
        let (mut tx, mut rx) = ws.split();
        let hello = Message::Hello {
            token: token.into(),
            device_id: device_id.into(),
            name: device_id.into(),
            role,
            capabilities: vec!["clipboard".into()],
            version: 1,
        };
        tx.send(WsMessage::Text(serde_json::to_string(&hello).unwrap().into()))
            .await
            .unwrap();
        // Expect Welcome
        let frame = rx.next().await.unwrap().unwrap();
        let msg: Message = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
        assert!(matches!(msg, Message::Welcome { .. }));
        (tx, rx)
    }

    #[tokio::test]
    async fn routes_messages_and_replaces_stale_peer() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(run_server(listener, "secret123".into()));

        let (mut pc_tx, mut pc_rx) =
            connect_peer(addr, "secret123", "desktop", DeviceRole::Desktop).await;
        let (_phone_old_tx, mut phone_old_rx) =
            connect_peer(addr, "secret123", "phone", DeviceRole::Android).await;

        // Reconnect phone with a fresh session — old session must be evicted immediately.
        let (mut phone_tx, mut phone_rx) =
            connect_peer(addr, "secret123", "phone", DeviceRole::Android).await;

        // Send a targeted ShellReq from desktop -> phone and ensure the NEW phone receives it.
        let req = Message::ShellReq {
            rid: "req-1".into(),
            from: String::new(),
            to: "phone".into(),
            command: "echo ok".into(),
            timeout_ms: 5000,
        };
        pc_tx
            .send(WsMessage::Text(serde_json::to_string(&req).unwrap().into()))
            .await
            .unwrap();

        let received = loop {
            let f = tokio::time::timeout(Duration::from_secs(2), phone_rx.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let m: Message = serde_json::from_str(&f.into_text().unwrap()).unwrap();
            if let Message::ShellReq { .. } = m {
                break m;
            }
        };
        assert_eq!(received.request_id(), Some("req-1"));

        // Send broadcast clip from phone -> desktop.
        let clip = Message::Clip {
            from: String::new(),
            to: None,
            kind: ClipKind::Text,
            text: Some("ping-clip".into()),
            mime: None,
            data_b64: None,
            hash: content_hash(b"ping-clip"),
            secret: false,
        };
        phone_tx
            .send(WsMessage::Text(serde_json::to_string(&clip).unwrap().into()))
            .await
            .unwrap();

        let got_clip = loop {
            let f = tokio::time::timeout(Duration::from_secs(2), pc_rx.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let m: Message = serde_json::from_str(&f.into_text().unwrap()).unwrap();
            if let Message::Clip { text, from, .. } = m {
                break (from, text);
            }
        };
        assert_eq!(got_clip, ("phone".into(), Some("ping-clip".into())));

        // Verify old phone session received a close frame (evicted).
        let old_evicted = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(Ok(frame)) = phone_old_rx.next().await {
                if matches!(frame, WsMessage::Close(_)) {
                    return true;
                }
            }
            true
        })
        .await
        .unwrap();
        assert!(old_evicted);

        srv.abort();
    }

    #[tokio::test]
    async fn relays_binary_stream_session_bidirectionally() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(run_server(listener, "secret123".into()));

        let url = format!("ws://{addr}");
        let (mut ws_a, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
        let (mut ws_b, _) = tokio_tungstenite::connect_async(&url).await.unwrap();

        let join = r#"{"type":"stream_join","token":"secret123","session":"sess-0123456789abcdef","peer_key":"0123456789abcdef0123456789abcdef","v":2}"#;
        ws_a.send(WsMessage::Text(join.into())).await.unwrap();
        ws_b.send(WsMessage::Text(join.into())).await.unwrap();

        let ra = ws_a.next().await.unwrap().unwrap().into_text().unwrap();
        let rb = ws_b.next().await.unwrap().unwrap().into_text().unwrap();
        assert!(ra.contains("stream_ready"));
        assert!(rb.contains("stream_ready"));

        // Send binary video frame A -> B and binary touch packet B -> A
        ws_a.send(WsMessage::Binary(vec![0x4c, 0x4d, 0x56, 0x31].into()))
            .await
            .unwrap();
        let got_b = ws_b.next().await.unwrap().unwrap();
        assert_eq!(got_b.into_data().as_ref(), &[0x4c, 0x4d, 0x56, 0x31]);

        ws_b.send(WsMessage::Binary(vec![2, 0, 1, 2, 3].into()))
            .await
            .unwrap();
        let got_a = ws_a.next().await.unwrap().unwrap();
        assert_eq!(got_a.into_data().as_ref(), &[2, 0, 1, 2, 3]);

        srv.abort();
    }

    #[tokio::test]
    async fn strangers_do_not_take_all_the_places() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("ws://{addr}");
        let srv = tokio::spawn(serve(listener, "secret123".into(), 8, 2));
        // Two that say nothing.
        let silent = [TcpStream::connect(addr).await.unwrap(), TcpStream::connect(addr).await.unwrap()];
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(tokio_tungstenite::connect_async(&url).await.is_err());
        drop(silent);
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Who has said who they are is none, however long they wait.
        let mut waiting = Vec::new();
        for i in 0..4 {
            let (mut ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
            let join = serde_json::json!({
                "type": "stream_join", "token": "secret123", "session": format!("sess-0123456789-{i}"),
                "peer_key": "0123456789abcdef0123456789abcdef", "v": 2,
            });
            ws.send(WsMessage::Text(join.to_string().into())).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            waiting.push(ws);
        }
        // A name that cannot be cut for the log.
        let (mut ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
        let join = serde_json::json!({"type": "stream_join", "token": "secret123", "session": "ééééééééé", "peer_key": "0123456789abcdef0123456789abcdef"});
        ws.send(WsMessage::Text(join.to_string().into())).await.unwrap();
        let said = ws.next().await.unwrap().unwrap().into_text().unwrap().to_string();
        assert!(said.contains("invalid_session"), "{said}");
        srv.abort();
    }

    #[tokio::test]
    async fn two_that_come_together_meet() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let srv = tokio::spawn(run_server(listener, "secret123".into()));
        for i in 0..40 {
            let come = async || {
                let (mut ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
                let join = serde_json::json!({
                    "type": "stream_join", "token": "secret123", "session": format!("sess-0123456789-{i}"),
                    "peer_key": "0123456789abcdef0123456789abcdef", "v": 2,
                });
                ws.send(WsMessage::Text(join.to_string().into())).await.unwrap();
                let said = tokio::time::timeout(Duration::from_secs(3), ws.next()).await;
                said.unwrap().unwrap().unwrap().into_text().unwrap().to_string()
            };
            let (a, b) = tokio::join!(come(), come());
            assert!(a.contains("stream_ready") && b.contains("stream_ready"), "{a} {b}");
        }
        srv.abort();
    }

    #[tokio::test]
    async fn a_phone_joins_with_the_key_of_the_session_and_nothing_else() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let srv = tokio::spawn(run_server(listener, "secret123".into()));
        let join = async |frame: serde_json::Value| {
            let (mut ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
            ws.send(WsMessage::Text(frame.to_string().into()))
                .await
                .unwrap();
            ws
        };
        let key = "0123456789abcdef0123456789abcdef";
        let session = "sess-0123456789abcdef";
        let phone = |key: &str| serde_json::json!({"type": "stream_join", "session": session, "peer_key": key});
        let pc = serde_json::json!({
            "type": "stream_join", "token": "secret123", "session": session, "peer_key": key, "v": 2,
        });
        async fn answer(
            ws: &mut WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
        ) -> String {
            ws.next().await.unwrap().unwrap().into_text().unwrap().to_string()
        }

        // Nobody opened the session yet.
        assert!(answer(&mut join(phone(key)).await).await.contains("unauthorized"));

        // The token alone opens nothing, nor with a key that is none.
        for key in [serde_json::Value::Null, "short".into()] {
            let mut frame = pc.clone();
            frame["peer_key"] = key;
            assert!(answer(&mut join(frame).await).await.contains("unauthorized"));
        }

        // A lume-mirror of before: its key is a good one, and it counts nothing.
        let mut frame = pc.clone();
        frame.as_object_mut().unwrap().remove("v");
        assert!(answer(&mut join(frame).await).await.contains("unauthorized"));

        let mut pc = join(pc).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Not the key, and the one who waits keeps waiting.
        for wrong in ["", "secret123", "0123456789abcdef0123456789abcdeX"] {
            assert!(answer(&mut join(phone(wrong)).await).await.contains("unauthorized"));
        }
        // Nor does the token come in where somebody waits, without the key or with another.
        for key in [serde_json::Value::Null, "0123456789abcdef0123456789abcdeX".into()] {
            let frame = serde_json::json!({
                "type": "stream_join", "token": "secret123", "session": session, "peer_key": key,
            });
            assert!(answer(&mut join(frame).await).await.contains("unauthorized"));
        }
        let mut ws = join(phone(key)).await;
        assert!(answer(&mut ws).await.contains("stream_ready"));
        assert!(answer(&mut pc).await.contains("stream_ready"));

        srv.abort();
    }
}
