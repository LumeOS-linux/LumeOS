pub mod clipboard;
mod image_head;
pub mod pair_keys;
pub mod sidecar_meet;
mod pairing;
mod routines;
mod sealed;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use clipboard::{ClipboardManager, spawn_wayland_watcher};
use futures_util::{SinkExt, StreamExt};
use lume_protocol::{
    BtOp, ClipKind, DeviceRole, LocalRequest, LocalResponse, Message, PeerInfo, content_hash,
    parse_error,
};
use lume_secure::pair::{Ends, Use};
use pair_keys::{PairKeys, Standing};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{RwLock, mpsc, oneshot};
use tokio::time::interval;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tracing::{debug, info, warn};
use uuid::Uuid;

const PING_INTERVAL_SECS: u64 = 25;
/// Of one line on the local socket.
const MAX_LOCAL_LINE: u64 = 1024 * 1024;
/// For one command, whatever was asked for.
const MAX_EXEC_MS: u64 = 10 * 60 * 1000;
/// For a routine to be on or off, with its answer.
const ROUTINE_MAX: Duration = Duration::from_secs(8);
/// From one sealed reading of a device's routines to the next that the open bus asks for.
const REREAD: Duration = Duration::from_secs(30);
/// Of those, how many in a row may fail.
const REREADS: u32 = 3;

/// Why a secret clip goes nowhere: neither link proves who is at the other end. The relay reads
/// what it carries, and a direct peer only shows the token, which the relay has too.
const SECRET_STAYS: &str = "a secret clip is not sent: no link proves the other device yet";

#[derive(Clone)]
pub struct DaemonConfig {
    pub device_id: String,
    pub device_name: String,
    pub token: String,
    pub direct_bind: Option<String>,
    pub relay_url: Option<String>,
    pub socket_path: PathBuf,
    pub state_file: PathBuf,
    /// The devices' own keys ([`pair_keys`]).
    pub pair_keys: Arc<PairKeys>,
    pub headset_mac: Option<String>,
    pub enable_clipboard_watcher: bool,
    /// Told each time a paired device comes online (Universal Control waits for it).
    pub came_online: Arc<tokio::sync::Notify>,
}

struct DirectPeer {
    conn_id: u64,
    info: PeerInfo,
    tx: mpsc::UnboundedSender<WsMessage>,
}

#[derive(Clone)]
pub struct DaemonState {
    cfg: Arc<DaemonConfig>,
    direct_peers: Arc<RwLock<HashMap<String, DirectPeer>>>,
    relay_peers: Arc<RwLock<HashMap<String, PeerInfo>>>,
    relay_tx: Arc<RwLock<Option<mpsc::UnboundedSender<WsMessage>>>>,
    pending_rpc: Arc<RwLock<HashMap<String, oneshot::Sender<Message>>>>,
    next_conn_id: Arc<AtomicU64>,
    clipboard: Arc<ClipboardManager>,
    /// The last word on where the Sidecar (to everyone) and Universal Control (to one device)
    /// listen, by topic and device: one that comes online later gets it too, without waiting
    /// for it to be said again.
    hosts: Arc<RwLock<HashMap<(String, Option<String>), Message>>>,
    keys: Arc<PairKeys>,
    pairing: pairing::Pairing,
    sealed: sealed::Sealed,
    routines: Arc<routines::Book>,
    meetings: Arc<sidecar_meet::Meetings>,
}

/// How a command may go.
enum Way {
    /// As it always went, for anyone on the way to read and change.
    Open,
    Sealed(pair_keys::KeyId, [u8; 32]),
}

impl DaemonState {
    pub fn new(cfg: DaemonConfig) -> Self {
        let rt_dir = cfg
            .state_file
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(default_runtime_dir);
        let self_device_id = cfg.device_id.clone();
        let pc = cfg.device_id.clone();
        let keys = cfg.pair_keys.clone();
        Self {
            cfg: Arc::new(cfg),
            direct_peers: Arc::new(RwLock::new(HashMap::new())),
            relay_peers: Arc::new(RwLock::new(HashMap::new())),
            relay_tx: Arc::new(RwLock::new(None)),
            pending_rpc: Arc::new(RwLock::new(HashMap::new())),
            next_conn_id: Arc::new(AtomicU64::new(1)),
            routines: Arc::new(routines::Book::new(&rt_dir, {
                let keys = keys.clone();
                move |device| keys.standing(device) == Standing::Keyed
            })),
            clipboard: Arc::new(ClipboardManager::new(rt_dir, self_device_id)),
            hosts: Arc::new(RwLock::new(HashMap::new())),
            pairing: pairing::Pairing::new(&pc, keys.clone()),
            sealed: sealed::Sealed::default(),
            meetings: Arc::default(),
            keys,
        }
    }

    pub async fn online_devices(&self) -> Vec<PeerInfo> {
        let mut merged: HashMap<String, PeerInfo> = HashMap::new();
        {
            let rp = self.relay_peers.read().await;
            for (k, v) in rp.iter() {
                if k != &self.cfg.device_id {
                    merged.insert(k.clone(), v.clone());
                }
            }
        }
        {
            let dp = self.direct_peers.read().await;
            for (k, v) in dp.iter() {
                merged.insert(k.clone(), v.info.clone());
            }
        }
        let mut list: Vec<PeerInfo> = merged.into_values().collect();
        list.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        list
    }

    async fn persist_state_file(&self) {
        let online = self.online_devices().await;
        let relay_connected = self.relay_tx.read().await.is_some();
        let payload = json!({
            "device_id": self.cfg.device_id,
            "relay_connected": relay_connected,
            "updated_at": chrono::Utc::now().to_rfc3339(),
            "online": online,
        });
        if let Ok(raw) = serde_json::to_string_pretty(&payload) {
            let tmp = self.cfg.state_file.with_extension("json.tmp");
            if let Some(parent) = tmp.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            if tokio::fs::write(&tmp, raw).await.is_ok() {
                let _ = tokio::fs::rename(&tmp, &self.cfg.state_file).await;
            }
        }
        let there: Vec<_> = online.iter().map(|p| (p.device_id.as_str(), p.name.as_str())).collect();
        self.routines.reach(&there, chrono::Utc::now().timestamp_millis());
        if self.cfg.enable_clipboard_watcher {
            self.clipboard
                .write_hub_compat(&self.cfg.device_id, &online)
                .await;
        }
    }

    /// Sends a message to a specific target (preferring direct WS over VPS relay),
    /// or broadcasts to all connected peers if `target` is None.
    ///
    /// Every message out of here passes through this, so this is where a secret clip stops.
    pub async fn send_message(&self, mut msg: Message) -> Result<(), String> {
        if msg.carries_secret() {
            return Err(SECRET_STAYS.into());
        }
        msg.stamp_from(&self.cfg.device_id);
        let raw = serde_json::to_string(&msg).map_err(|e| e.to_string())?;

        if let Some(target_id) = msg.target() {
            {
                let dp = self.direct_peers.read().await;
                if let Some(peer) = dp.get(target_id) {
                    return peer
                        .tx
                        .send(WsMessage::Text(raw.into()))
                        .map_err(|_| format!("direct channel closed for {target_id}"));
                }
            }
            {
                let rp = self.relay_peers.read().await;
                let rtx = self.relay_tx.read().await;
                if rp.contains_key(target_id)
                    && let Some(tx) = rtx.as_ref()
                {
                    return tx
                        .send(WsMessage::Text(raw.into()))
                        .map_err(|_| "relay channel closed".to_string());
                }
            }
            Err(format!("device '{target_id}' is offline"))
        } else {
            let mut sent = false;
            {
                let dp = self.direct_peers.read().await;
                for peer in dp.values() {
                    if peer.tx.send(WsMessage::Text(raw.clone().into())).is_ok() {
                        sent = true;
                    }
                }
            }
            {
                let rtx = self.relay_tx.read().await;
                if let Some(tx) = rtx.as_ref()
                    && tx.send(WsMessage::Text(raw.into())).is_ok()
                {
                    sent = true;
                }
            }
            if sent {
                Ok(())
            } else {
                Err("no connected devices".into())
            }
        }
    }

    pub async fn rpc_call(&self, msg: Message, timeout: Duration) -> Result<Message, String> {
        self.rpc(msg, timeout).await.map_err(|(_, why)| why)
    }

    /// Of a failure, whether `msg` went out first.
    async fn rpc(&self, msg: Message, timeout: Duration) -> Result<Message, (bool, String)> {
        let rid = msg
            .request_id()
            .ok_or_else(|| (false, "message has no rid".to_string()))?
            .to_string();
        let (tx, rx) = oneshot::channel();
        {
            self.pending_rpc.write().await.insert(rid.clone(), tx);
        }

        if let Err(e) = self.send_message(msg).await {
            self.pending_rpc.write().await.remove(&rid);
            return Err((false, e));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(_)) => Err((true, "rpc channel cancelled".into())),
            Err(_) => {
                self.pending_rpc.write().await.remove(&rid);
                Err((true, format!("rpc timeout after {}ms", timeout.as_millis())))
            }
        }
    }

    /// Hands `device`, which just came online, the last announcements meant for it.
    async fn tell_hosts(&self, device: &str) {
        self.cfg.came_online.notify_one();
        let kept: Vec<Message> = self.hosts.read().await.values().cloned().collect();
        for msg in kept {
            let Message::Bus { from, to, topic, payload } = msg else {
                continue;
            };
            if to.as_deref().is_some_and(|t| t != device) {
                continue;
            }
            let msg = Message::Bus {
                from,
                to: Some(device.to_string()),
                topic,
                payload,
            };
            if let Err(e) = self.send_message(msg).await {
                debug!(%device, error = %e, "could not tell where the Sidecar or Universal Control listens");
            }
        }
    }

    async fn handle_incoming_message(&self, msg: Message) {
        if let Some(rid) = msg.request_id()
            && matches!(
                msg,
                Message::ShellRes { .. }
                    | Message::PhoneStatusRes { .. }
                    | Message::RadioSetRes { .. }
                    | Message::BtRes { .. }
                    | Message::HeadsetState { .. }
                    | Message::SidecarAnswer { .. }
            )
        {
            if let Some(waiter) = self.pending_rpc.write().await.remove(rid) {
                let _ = waiter.send(msg);
                return;
            }
        }

        match msg {
            Message::Devices { online } => {
                let mut rp = self.relay_peers.write().await;
                let before: std::collections::HashSet<String> = rp.keys().cloned().collect();
                rp.clear();
                for p in online {
                    if p.device_id != self.cfg.device_id {
                        rp.insert(p.device_id.clone(), p);
                    }
                }
                let arrived: Vec<String> = rp
                    .values()
                    .filter(|p| p.role == DeviceRole::Android && !before.contains(&p.device_id))
                    .map(|p| p.device_id.clone())
                    .collect();
                drop(rp);
                self.persist_state_file().await;
                for device in arrived {
                    self.tell_hosts(&device).await;
                }
            }
            Message::ClipIncoming {
                from, kind, size, ..
            } => {
                debug!(%from, ?kind, size, "incoming clip notification");
                self.clipboard.record_incoming(&from, kind, size).await;
            }
            Message::Clip {
                from,
                kind,
                text,
                data_b64,
                hash,
                secret,
                ..
            } => {
                info!(%from, ?kind, secret, "received clip from peer");
                let applied = self
                    .clipboard
                    .apply_remote_clip(&from, kind, text, data_b64, hash.clone(), secret)
                    .await;
                if let Err(reason) = applied {
                    warn!(%from, reason, "clip not applied");
                }
                // The answer may take the relay when the clip did not, and the hash of a
                // password is enough to find a short one.
                if secret {
                    return;
                }
                let ack = Message::ClipAck {
                    from: self.cfg.device_id.clone(),
                    to: Some(from),
                    hash,
                    delivered_to: applied.is_ok().then(|| self.cfg.device_id.clone()).into_iter().collect(),
                    reason: applied.err().map(Into::into),
                };
                let _ = self.send_message(ack).await;
            }
            Message::HeadsetSwitchReq {
                rid, from, target, ..
            } => {
                let state = self.clone();
                tokio::spawn(async move {
                    let res = state.orchestrate_headset_switch(&target, Some(rid)).await;
                    let _ = state.send_message(res).await;
                    debug!(%from, %target, "handled headset switch request");
                });
            }
            // Before what writes down every other one.
            Message::Bus { topic, payload, .. } if topic == lume_protocol::EXEC_SEAL_TOPIC => {
                self.sealed.heard(payload);
            }
            Message::Bus { from, topic, payload, .. } if topic == routines::TOPIC => {
                if self.routines_heard(&from, &payload, routines::Said::Open).await == routines::Heard::Stale
                    && self.routines.read_begins(&from)
                {
                    tokio::spawn(self.clone().read_routines(from));
                }
            }
            // Nor this one: who reads the log has no use for it.
            Message::Bus { from, topic, payload, .. } if topic == lume_protocol::SIDECAR_MEET_TOPIC => {
                match self.meetings.heard(&self.keys, &from, payload) {
                    Ok(meeting) => {
                        tokio::spawn(async move {
                            match sidecar_meet::hand_over(&default_runtime_dir(), &meeting).await {
                                Ok(()) => info!(%from, "asked the Sidecar to meet the device at the relay"),
                                Err(e) => warn!(%from, error = %e, "no Sidecar here to meet the device"),
                            }
                        });
                    }
                    Err(why) => warn!(%from, why, "a meeting with the Sidecar left out"),
                }
            }
            Message::Bus {
                from,
                topic,
                payload,
                ..
            } => {
                info!(%from, %topic, %payload, "received bus event");
            }
            Message::Error { code, msg } => {
                warn!(%code, %msg, "remote error");
            }
            _ => {}
        }
    }

    async fn orchestrate_headset_switch(&self, target: &str, rid: Option<String>) -> Message {
        let started = std::time::Instant::now();
        let Some(mac) = self.cfg.headset_mac.clone() else {
            return Message::HeadsetState {
                rid,
                ok: false,
                with: String::new(),
                battery: None,
                moving: None,
                error: Some("LUME_HEADSET_MAC not configured on lumed".into()),
                ms: started.elapsed().as_millis() as u64,
            };
        };

        let peers = self.online_devices().await;
        let android_peers: Vec<String> = peers
            .into_iter()
            .filter(|p| p.role == DeviceRole::Android)
            .map(|p| p.device_id)
            .collect();

        // 1. Release on all Android peers except target (using strong mode + hold).
        let mut held_peers = Vec::new();
        for dev in &android_peers {
            if dev == target {
                continue;
            }
            let req = Message::BtReq {
                rid: Uuid::new_v4().to_string(),
                from: self.cfg.device_id.clone(),
                to: dev.clone(),
                op: BtOp::Disconnect,
                mac: Some(mac.clone()),
                wait_ms: 8000,
                rounds: 1,
                strong_ms: 2000,
                hold: true,
            };
            if self.rpc_call(req, Duration::from_secs(15)).await.is_ok() {
                held_peers.push(dev.clone());
            }
        }

        // 2. Disconnect on PC if target != desktop.
        if target != "pc" && target != self.cfg.device_id {
            let _ = tokio::process::Command::new("bluetoothctl")
                .args(["disconnect", &mac])
                .output()
                .await;
        }

        // 3. Connect on target.
        let mut battery = None;
        let (ok, error) = if target == "pc" || target == self.cfg.device_id {
            let out = tokio::process::Command::new("bluetoothctl")
                .args(["connect", &mac])
                .output()
                .await;
            match out {
                Ok(o) if o.status.success() => (true, None),
                Ok(o) => (
                    false,
                    Some(String::from_utf8_lossy(&o.stdout).trim().to_string()),
                ),
                Err(e) => (false, Some(e.to_string())),
            }
        } else {
            let req = Message::BtReq {
                rid: Uuid::new_v4().to_string(),
                from: self.cfg.device_id.clone(),
                to: target.to_string(),
                op: BtOp::Connect,
                mac: Some(mac.clone()),
                wait_ms: 8000,
                rounds: 3,
                strong_ms: 0,
                hold: false,
            };
            match self.rpc_call(req, Duration::from_secs(30)).await {
                Ok(Message::BtRes {
                    ok,
                    battery: b,
                    error,
                    ..
                }) => {
                    battery = b;
                    (ok, error)
                }
                Ok(_) => (false, Some("unexpected response".into())),
                Err(e) => (false, Some(e)),
            }
        };

        // 4. Re-enable Bluetooth on any Android peer that held it off during handoff.
        for dev in held_peers {
            let req = Message::BtReq {
                rid: Uuid::new_v4().to_string(),
                from: self.cfg.device_id.clone(),
                to: dev,
                op: BtOp::Religa,
                mac: Some(mac.clone()),
                wait_ms: 5000,
                rounds: 1,
                strong_ms: 0,
                hold: false,
            };
            let _ = self.send_message(req).await;
        }

        Message::HeadsetState {
            rid,
            ok,
            with: if ok {
                target.to_string()
            } else {
                String::new()
            },
            battery,
            moving: None,
            error,
            ms: started.elapsed().as_millis() as u64,
        }
    }

    /// How each device stands, by its id.
    fn keys_status(&self) -> serde_json::Value {
        let of = |(id, standing, pending): (String, Standing, bool)| {
            (id, json!({ "state": standing.name(), "pending": pending }))
        };
        self.keys.standings().into_iter().map(of).collect::<serde_json::Map<_, _>>().into()
    }

    /// How a command may go to `device`. A refusal says that none did.
    fn exec_way(&self, device: &str, require_key: bool) -> Result<Way, LocalResponse> {
        let no = |why: String| Err(LocalResponse::refuse("no_pair_key", why).sent(false));
        if self.pairing.running(device) {
            return no(format!("'{device}' is agreeing on its key"));
        }
        match self.keys.standing(device) {
            Standing::Old if !require_key => Ok(Way::Open),
            Standing::Keyed if let Some((id, key)) = self.keys.for_use(device, Use::Exec) => Ok(Way::Sealed(id, key)),
            _ => no(format!("'{device}' has no key: connect the cable once")),
        }
    }

    async fn exec(&self, device: String, command: String, timeout_ms: u64, require_key: bool) -> LocalResponse {
        let (id, key) = match self.exec_way(&device, require_key) {
            Ok(Way::Open) => return self.exec_open(device, command, timeout_ms).await,
            Ok(Way::Sealed(id, key)) => (id, key),
            Err(refused) => return refused,
        };
        if command.len() > sealed::MAX_TEXT {
            return LocalResponse::err(format!("a command has at most {} bytes", sealed::MAX_TEXT)).sent(false);
        }
        let ends = Ends {
            pc: &self.cfg.device_id,
            device: &device,
        };
        let send = |payload: Value| {
            self.send_message(Message::Bus {
                from: self.cfg.device_id.clone(),
                to: Some(device.clone()),
                topic: lume_protocol::EXEC_SEAL_TOPIC.into(),
                payload,
            })
        };
        let still = || !self.pairing.running(&device) && self.keys.is_current(&device, &id);
        let ms = timeout_ms.min(MAX_EXEC_MS);
        let request = json!({ "type": "exec", "command": command, "timeout_ms": ms });
        match self.sealed.ask(ends, key, still, send, &request, Duration::from_millis(ms)).await {
            Ok(mut said) if said.is_object() => {
                said["sealed"] = json!(true);
                LocalResponse::ok(said)
            }
            Ok(_) => LocalResponse::refuse("seal_failed", "the device answered something else").sent(true),
            Err(e) => LocalResponse::refuse("seal_failed", e.why).sent(e.sent),
        }
    }

    /// What `device` says its routines are, if it is there.
    async fn routines_heard(&self, device: &str, said: &Value, way: routines::Said) -> routines::Heard {
        match self.online_devices().await.iter().find(|p| p.device_id == device) {
            Some(p) => self.routines.heard(device, &p.name, said, way, chrono::Utc::now().timestamp_millis()),
            None => routines::Heard::Nothing,
        }
    }

    /// Reads them sealed for as long as what comes in the open doesn't follow from what is known.
    async fn read_routines(self, device: String) {
        let mut left = REREADS;
        while self.routines.read_again(&device) {
            match self.ask_routines(&device, json!({ "type": "routines", "v": 1 })).await {
                Ok(()) => left = REREADS,
                // Nobody says it twice: it is this one's to try again.
                Err(_) if left > 1 => {
                    left -= 1;
                    self.routines.read_begins(&device);
                }
                Err(_) => {}
            }
            tokio::time::sleep(REREAD).await;
        }
    }

    /// Asks the device about its routines, sealed: what goes in the open could come from anyone.
    async fn ask_routines(&self, device: &str, request: Value) -> Result<(), LocalResponse> {
        let refuse = |(code, why): routines::Refused| LocalResponse::refuse(code, why);
        let (id, key) = match self.exec_way(device, true)? {
            Way::Sealed(id, key) => (id, key),
            Way::Open => return Err(LocalResponse::refuse("no_pair_key", "connect the cable once")),
        };
        if !self.online_devices().await.iter().any(|p| p.device_id == device) {
            return Err(LocalResponse::refuse("offline", format!("device '{device}' is offline")));
        }
        let ends = Ends { pc: &self.cfg.device_id, device };
        let send = |payload: Value| {
            self.send_message(Message::Bus {
                from: self.cfg.device_id.clone(),
                to: Some(device.to_string()),
                topic: lume_protocol::EXEC_SEAL_TOPIC.into(),
                payload,
            })
        };
        // The last thing before the request goes.
        let went = AtomicBool::new(false);
        let still = || {
            let still = !self.pairing.running(device) && self.keys.is_current(device, &id);
            went.store(still, Ordering::Relaxed);
            still
        };
        let asked = self.sealed.ask(ends, key, still, send, &request, Duration::ZERO);
        let said = match tokio::time::timeout(ROUTINE_MAX, asked).await {
            Ok(Ok(said)) => said,
            Ok(Err(e)) => {
                warn!(%device, why = %e.why, "its routines could not be asked for");
                return Err(refuse(if e.sent { routines::TIMEOUT } else { routines::SILENT }));
            }
            Err(_) => return Err(refuse(if went.load(Ordering::Relaxed) { routines::TIMEOUT } else { routines::SILENT })),
        };
        routines::answer(&said).map_err(refuse)?;
        // Before whoever asked hears of it.
        self.routines_heard(device, &said, routines::Said::Sealed).await;
        Ok(())
    }

    async fn routine_set(&self, device: String, id: String, on: bool) -> LocalResponse {
        if !routines::is_routine(&id) {
            return LocalResponse::refuse("unknown_routine", "that is no routine's id");
        }
        let request = json!({ "type": "routine_set", "v": 1, "id": id, "on": on });
        match self.ask_routines(&device, request).await {
            Ok(()) => match self.routines.of(&device) {
                Some(state) => LocalResponse::ok(state),
                None => LocalResponse::refuse("offline", "the device went away"),
            },
            Err(refused) => {
                // It may have changed: how it is now, but never the change again.
                if refused.code.as_deref() == Some(routines::TIMEOUT.0) {
                    let state = self.clone();
                    tokio::spawn(async move {
                        let _ = state.ask_routines(&device, json!({ "type": "routines", "v": 1 })).await;
                    });
                }
                refused
            }
        }
    }

    /// To a device from before the keys.
    async fn exec_open(&self, device: String, command: String, timeout_ms: u64) -> LocalResponse {
        let msg = Message::ShellReq {
            rid: Uuid::new_v4().to_string(),
            from: self.cfg.device_id.clone(),
            to: device,
            command,
            timeout_ms,
        };
        match self.rpc(msg, Duration::from_millis(timeout_ms.saturating_add(3000))).await {
            Ok(Message::ShellRes {
                ok,
                exit_code,
                stdout,
                ms,
                ..
            }) => LocalResponse::ok(json!({
                "ok": ok,
                "exit_code": exit_code,
                "stdout": stdout,
                "ms": ms,
                "sealed": false,
            })),
            Ok(other) => LocalResponse::err(format!("unexpected reply: {other:?}")).sent(true),
            Err((sent, e)) => LocalResponse::err(e).sent(sent),
        }
    }

    pub async fn handle_local_request(&self, req: LocalRequest) -> LocalResponse {
        match req {
            LocalRequest::Status => LocalResponse::ok(json!({
                "device_id": self.cfg.device_id,
                "relay_connected": self.relay_tx.read().await.is_some(),
                "online": self.online_devices().await,
                "keys": self.keys_status(),
                "exec_seal": 1,
            })),
            LocalRequest::Devices => LocalResponse::ok(json!({
                "online": self.online_devices().await,
            })),
            LocalRequest::PairStart { device } => self.pairing.start(&device).await,
            LocalRequest::PairStatus { device } => self.pairing.status(&device),
            LocalRequest::PairAnswer { device, code, same } => self.pairing.answer(&device, &code, same),
            LocalRequest::PairCancel { device } => self.pairing.cancel(&device),
            LocalRequest::Exec {
                device,
                command,
                timeout_ms,
                require_key,
            } => {
                self.exec(device, command, timeout_ms, require_key).await
            }
            LocalRequest::RoutineSet { device, id, on } => self.routine_set(device, id, on).await,
            LocalRequest::PhoneStatus { device } => {
                let msg = Message::PhoneStatusReq {
                    rid: Uuid::new_v4().to_string(),
                    from: self.cfg.device_id.clone(),
                    to: device,
                };
                match self.rpc_call(msg, Duration::from_secs(10)).await {
                    Ok(Message::PhoneStatusRes {
                        ok,
                        status,
                        error,
                        ms,
                        ..
                    }) => {
                        if ok {
                            LocalResponse::ok(json!({ "status": status, "ms": ms }))
                        } else {
                            LocalResponse::err(error.unwrap_or_else(|| "phone_status failed".into()))
                        }
                    }
                    Ok(other) => LocalResponse::err(format!("unexpected reply: {other:?}")),
                    Err(e) => LocalResponse::err(e),
                }
            }
            LocalRequest::RadioSet {
                device,
                radio,
                enabled,
            } => {
                let msg = Message::RadioSetReq {
                    rid: Uuid::new_v4().to_string(),
                    from: self.cfg.device_id.clone(),
                    to: device,
                    radio,
                    enabled,
                };
                match self.rpc_call(msg, Duration::from_secs(10)).await {
                    Ok(Message::RadioSetRes { ok, error, .. }) => {
                        if ok {
                            LocalResponse::ok(json!({ "ok": true }))
                        } else {
                            LocalResponse::err(error.unwrap_or_else(|| "radio_set failed".into()))
                        }
                    }
                    Ok(other) => LocalResponse::err(format!("unexpected reply: {other:?}")),
                    Err(e) => LocalResponse::err(e),
                }
            }
            LocalRequest::Bt {
                device,
                op,
                mac,
                wait_ms,
                rounds,
                strong_ms,
                hold,
            } => {
                let msg = Message::BtReq {
                    rid: Uuid::new_v4().to_string(),
                    from: self.cfg.device_id.clone(),
                    to: device,
                    op,
                    mac,
                    wait_ms,
                    rounds,
                    strong_ms,
                    hold,
                };
                match self
                    .rpc_call(msg, Duration::from_millis(wait_ms.saturating_mul(rounds as u64).max(15_000) + 5_000))
                    .await
                {
                    Ok(reply @ Message::BtRes { .. }) => {
                        LocalResponse::ok(serde_json::to_value(reply).unwrap_or_default())
                    }
                    Ok(other) => LocalResponse::err(format!("unexpected reply: {other:?}")),
                    Err(e) => LocalResponse::err(e),
                }
            }
            LocalRequest::HeadsetSwitch { target } => {
                let reply = self.orchestrate_headset_switch(&target, None).await;
                LocalResponse::ok(serde_json::to_value(reply).unwrap_or_default())
            }
            LocalRequest::ClipSend { text, secret, to } => {
                let hash = content_hash(text.as_bytes());
                let msg = Message::Clip {
                    from: self.cfg.device_id.clone(),
                    to,
                    kind: ClipKind::Text,
                    text: Some(text),
                    mime: None,
                    data_b64: None,
                    hash: hash.clone(),
                    secret,
                };
                match self.send_message(msg).await {
                    Ok(()) => LocalResponse::ok(json!({ "sent": true, "hash": hash })),
                    Err(e) => LocalResponse::err(e),
                }
            }
            LocalRequest::BusPublish { topic, .. } if topic == lume_protocol::EXEC_SEAL_TOPIC => {
                LocalResponse::err("that topic is not for programs")
            }
            LocalRequest::BusPublish { topic, payload, to } => {
                let msg = Message::Bus {
                    from: self.cfg.device_id.clone(),
                    to,
                    topic,
                    payload,
                };
                if let Message::Bus { topic, to, .. } = &msg
                    && ((topic == lume_protocol::SIDECAR_HOSTS_TOPIC && to.is_none())
                        || (topic == lume_universal::net::HOSTS_TOPIC && to.is_some()))
                {
                    self.hosts.write().await.insert((topic.clone(), to.clone()), msg.clone());
                }
                match self.send_message(msg).await {
                    Ok(()) => LocalResponse::ok(json!({ "published": true })),
                    Err(e) => LocalResponse::err(e),
                }
            }
            LocalRequest::SidecarOffer {
                device,
                session_id,
                host_ips,
                port,
                auth_token,
                mode,
                codec,
                width,
                height,
                fps,
                bitrate_kbps,
                usb_ready,
            } => {
                let msg = Message::SidecarOffer {
                    rid: Uuid::new_v4().to_string(),
                    from: self.cfg.device_id.clone(),
                    to: device,
                    session_id,
                    host_ips,
                    port,
                    auth_token,
                    mode,
                    codec,
                    width,
                    height,
                    fps,
                    bitrate_kbps,
                    usb_ready,
                };
                // The device asks the person first, for up to a minute.
                match self.rpc_call(msg, Duration::from_secs(75)).await {
                    Ok(Message::SidecarAnswer { accepted: false, error, .. }) => {
                        LocalResponse::err(error.unwrap_or_else(|| "refused on the device".into()))
                    }
                    Ok(reply @ Message::SidecarAnswer { .. }) => {
                        LocalResponse::ok(serde_json::to_value(reply).unwrap_or_default())
                    }
                    Ok(other) => LocalResponse::err(format!("unexpected reply: {other:?}")),
                    Err(e) => LocalResponse::err(e),
                }
            }
            LocalRequest::UniversalResume { device } => match lume_universal::resume(&device).await {
                Ok(()) => LocalResponse::ok(json!({ "on": true })),
                Err(e) => LocalResponse::err(e),
            },
            LocalRequest::SidecarStop {
                device,
                session_id,
                reason,
            } => {
                let msg = Message::SidecarStop {
                    from: self.cfg.device_id.clone(),
                    to: device,
                    session_id,
                    reason,
                };
                match self.send_message(msg).await {
                    Ok(()) => LocalResponse::ok(json!({ "stopped": true })),
                    Err(e) => LocalResponse::err(e),
                }
            }
        }
    }
}

pub async fn run_daemon(cfg: DaemonConfig) -> Result<(), Box<dyn std::error::Error>> {
    let state = DaemonState::new(cfg.clone());
    state.persist_state_file().await;

    // 1. Direct WS listener (Tailscale / Bluetooth PAN).
    if let Some(bind_addr) = cfg.direct_bind.clone() {
        let listener = TcpListener::bind(&bind_addr).await?;
        info!(bind = %bind_addr, "lumed direct WS listening");
        let st = state.clone();
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, addr)) => {
                        let s = st.clone();
                        tokio::spawn(async move {
                            if let Err(e) = handle_direct_ws(stream, addr, s).await {
                                debug!(%addr, error = %e, "direct peer closed");
                            }
                        });
                    }
                    Err(e) => warn!(error = %e, "direct accept error"),
                }
            }
        });
    }

    // Only now: a second lumed ends at the port above, before it touches the first one's files.
    {
        // Before they are read: no change is missed.
        let (routines, mut changed) = (state.routines.clone(), lume_universal::net::Keys::changed(&*state.keys));
        state.routines.open();
        tokio::spawn(async move {
            while changed.changed().await.is_ok() {
                routines.keys_changed();
            }
        });
    }
    if cfg.enable_clipboard_watcher {
        state.clipboard.forget_last_run().await;
        spawn_wayland_watcher(state.clone(), state.clipboard.clone());
    }

    // 2. Outbound VPS WSS Relay client (auto-reconnecting).
    if let Some(relay_url) = cfg.relay_url.clone() {
        let st = state.clone();
        tokio::spawn(async move {
            run_relay_uplink(relay_url, st).await;
        });
    }

    // 3. Local Unix socket server for lume-ctl and local integrations.
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    tokio::select! {
        ended = run_unix_ipc(&cfg.socket_path, state.clone()) => ended?,
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    // No device is within reach of this computer without it.
    state.routines.reach(&[], chrono::Utc::now().timestamp_millis());
    Ok(())
}

async fn handle_direct_ws(
    stream: TcpStream,
    addr: SocketAddr,
    state: DaemonState,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let ws = tokio_tungstenite::accept_async(stream).await?;
    let (mut ws_tx, mut ws_rx) = ws.split();

    let first = tokio::time::timeout(Duration::from_secs(10), ws_rx.next())
        .await
        .map_err(|_| "hello timeout")?
        .ok_or("closed before hello")??;
    let first_text = match first {
        WsMessage::Text(t) => t.to_string(),
        _ => return Err("expected text hello".into()),
    };

    let (device_id, info) = match serde_json::from_str::<Message>(&first_text)? {
        Message::Hello {
            token,
            device_id,
            name,
            role,
            capabilities,
            ..
        } => {
            if token != state.cfg.token {
                let err = serde_json::to_string(&Message::Error {
                    code: "unauthorized".into(),
                    msg: "invalid token".into(),
                })?;
                let _ = ws_tx.send(WsMessage::Text(err.into())).await;
                return Err("unauthorized".into());
            }
            (
                device_id.clone(),
                PeerInfo {
                    device_id,
                    name,
                    role,
                    capabilities,
                    paused: false,
                },
            )
        }
        _ => return Err("first frame must be hello".into()),
    };

    let conn_id = state.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::unbounded_channel::<WsMessage>();

    {
        let mut dp = state.direct_peers.write().await;
        if let Some(old) = dp.insert(
            device_id.clone(),
            DirectPeer {
                conn_id,
                info,
                tx: tx.clone(),
            },
        ) {
            let _ = old.tx.send(WsMessage::Close(None));
        }
    }
    info!(%device_id, %addr, "direct peer connected");
    state.persist_state_file().await;

    let welcome = Message::Welcome {
        peer_id: state.cfg.device_id.clone(),
        online: state.online_devices().await,
    };
    let _ = tx.send(WsMessage::Text(serde_json::to_string(&welcome)?.into()));
    state.tell_hosts(&device_id).await;

    let write_task = tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(PING_INTERVAL_SECS));
        ticker.tick().await;
        loop {
            tokio::select! {
                maybe_msg = rx.recv() => match maybe_msg {
                    Some(WsMessage::Close(f)) => { let _ = ws_tx.send(WsMessage::Close(f)).await; break; }
                    Some(m) => if ws_tx.send(m).await.is_err() { break; },
                    None => break,
                },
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

    while let Some(frame) = ws_rx.next().await {
        match frame {
            Ok(WsMessage::Text(text)) => match serde_json::from_str::<Message>(&text) {
                Ok(Message::Ping { ts }) => {
                    if let Ok(raw) = serde_json::to_string(&Message::Pong { ts }) {
                        let _ = tx.send(WsMessage::Text(raw.into()));
                    }
                }
                Ok(Message::Pong { .. }) | Ok(Message::Hello { .. }) => {}
                Ok(mut msg) => {
                    msg.stamp_from(&device_id);
                    state.handle_incoming_message(msg).await;
                }
                Err(e) => warn!(%device_id, error = %parse_error(&e), "invalid json from direct peer"),
            },
            Ok(WsMessage::Close(_)) => break,
            Ok(_) => {}
            Err(_) => break,
        }
    }

    write_task.abort();
    {
        let mut dp = state.direct_peers.write().await;
        if dp.get(&device_id).is_some_and(|p| p.conn_id == conn_id) {
            dp.remove(&device_id);
        }
    }
    info!(%device_id, "direct peer disconnected");
    state.persist_state_file().await;
    Ok(())
}

async fn run_relay_uplink(url: String, state: DaemonState) {
    let mut backoff = 2u64;
    loop {
        match tokio_tungstenite::connect_async(&url).await {
            Ok((ws, _)) => {
                info!(%url, "connected to lume-relay");
                backoff = 2;
                let (mut ws_tx, mut ws_rx) = ws.split();
                let (tx, mut rx) = mpsc::unbounded_channel::<WsMessage>();

                let hello = Message::Hello {
                    token: state.cfg.token.clone(),
                    device_id: state.cfg.device_id.clone(),
                    name: state.cfg.device_name.clone(),
                    role: DeviceRole::Desktop,
                    capabilities: vec!["clipboard".into(), "bt".into(), "bus".into()],
                    version: lume_protocol::PROTOCOL_VERSION,
                };
                if let Ok(raw) = serde_json::to_string(&hello) {
                    let _ = tx.send(WsMessage::Text(raw.into()));
                }

                *state.relay_tx.write().await = Some(tx.clone());
                state.persist_state_file().await;

                let write_task = tokio::spawn(async move {
                    while let Some(m) = rx.recv().await {
                        if ws_tx.send(m).await.is_err() {
                            break;
                        }
                    }
                });

                while let Some(frame) = ws_rx.next().await {
                    match frame {
                        Ok(WsMessage::Text(text)) => match serde_json::from_str::<Message>(&text) {
                            Ok(Message::Ping { ts }) => {
                                if let Ok(raw) = serde_json::to_string(&Message::Pong { ts }) {
                                    let _ = tx.send(WsMessage::Text(raw.into()));
                                }
                            }
                            Ok(Message::Welcome { online, .. }) => {
                                let mut rp = state.relay_peers.write().await;
                                rp.clear();
                                for p in online {
                                    if p.device_id != state.cfg.device_id {
                                        rp.insert(p.device_id.clone(), p);
                                    }
                                }
                                // Back on the relay: every device there is new to us, and hears
                                // where the Sidecar listens now rather than in a minute.
                                let androids: Vec<String> = rp
                                    .values()
                                    .filter(|p| p.role == DeviceRole::Android)
                                    .map(|p| p.device_id.clone())
                                    .collect();
                                drop(rp);
                                state.persist_state_file().await;
                                for device in androids {
                                    state.tell_hosts(&device).await;
                                }
                            }
                            Ok(msg) => state.handle_incoming_message(msg).await,
                            Err(e) => warn!(error = %parse_error(&e), "invalid json from relay"),
                        },
                        Ok(WsMessage::Close(_)) => break,
                        Ok(_) => {}
                        Err(e) => {
                            warn!(error = %e, "relay read error");
                            break;
                        }
                    }
                }

                write_task.abort();
                *state.relay_tx.write().await = None;
                state.relay_peers.write().await.clear();
                state.persist_state_file().await;
                warn!(%url, "disconnected from lume-relay");
            }
            Err(e) => {
                warn!(%url, error = %e, retry_s = backoff, "failed to connect to lume-relay");
            }
        }
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(30);
    }
}

async fn run_unix_ipc(socket_path: &Path, state: DaemonState) -> std::io::Result<()> {
    if let Some(parent) = socket_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let _ = tokio::fs::remove_file(socket_path).await;
    let listener = UnixListener::bind(socket_path)?;
    info!(socket = %socket_path.display(), "lumed local IPC listening");

    loop {
        let (stream, _) = listener.accept().await?;
        let st = state.clone();
        tokio::spawn(async move {
            let _ = handle_unix_client(stream, st).await;
        });
    }
}

async fn handle_unix_client(stream: UnixStream, state: DaemonState) -> std::io::Result<()> {
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r.take(MAX_LOCAL_LINE + 1));
    let mut line = String::new();
    let n = reader.read_line(&mut line).await?;
    if n == 0 || n as u64 > MAX_LOCAL_LINE {
        return Ok(());
    }
    let resp = match serde_json::from_str::<LocalRequest>(line.trim()) {
        Ok(req) => state.handle_local_request(req).await,
        Err(e) => LocalResponse::err(format!("invalid request: {e}")),
    };
    let out = serde_json::to_string(&resp).unwrap_or_else(|_| "{\"ok\":false}".into());
    w.write_all(out.as_bytes()).await?;
    w.write_all(b"\n").await?;
    w.flush().await
}

pub fn default_runtime_dir() -> PathBuf {
    std::env::var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp"))
}

pub async fn send_local_request(
    socket_path: &Path,
    req: &LocalRequest,
) -> Result<LocalResponse, Box<dyn std::error::Error>> {
    let stream = UnixStream::connect(socket_path).await?;
    let (r, mut w) = stream.into_split();
    let raw = serde_json::to_string(req)?;
    w.write_all(raw.as_bytes()).await?;
    w.write_all(b"\n").await?;
    w.flush().await?;

    let mut reader = BufReader::new(r);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    Ok(serde_json::from_str(line.trim())?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn end_to_end_unix_ipc_to_mock_android_via_relay() {
        // 1. Start lume-relay on ephemeral port.
        let relay_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_addr = relay_listener.local_addr().unwrap();
        let relay_task = tokio::spawn(lume_relay::run_server(relay_listener, "tok".into()));

        // 2. Start lumed connected to that relay + Unix socket in temp dir.
        let tmp_dir = std::env::temp_dir().join(format!("lume-test-{}", Uuid::new_v4()));
        let sock = tmp_dir.join("lume.sock");
        let state_file = tmp_dir.join("lume-devices.json");
        let pair_keys = tmp_dir.join("pair-keys.json");
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let settings = tmp_dir.join("settings.json");
        std::fs::write(&settings, r#"{"phone_device_id":"phone"}"#).unwrap();
        pair_keys::migrate_legacy(&pair_keys, &settings).unwrap();
        let cfg = DaemonConfig {
            device_id: "desktop".into(),
            device_name: "Desktop".into(),
            token: "tok".into(),
            direct_bind: None,
            relay_url: Some(format!("ws://{relay_addr}")),
            socket_path: sock.clone(),
            state_file,
            pair_keys: Arc::new(PairKeys::open(pair_keys)),
            headset_mac: None,
            enable_clipboard_watcher: false,
            came_online: Arc::default(),
        };
        let daemon_task = tokio::spawn(async move {
            let _ = run_daemon(cfg).await;
        });

        // 3. Connect a mock Android peer ("phone") that answers ShellReq.
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{relay_addr}"))
            .await
            .unwrap();
        let (mut atx, mut arx) = ws.split();
        let hello = Message::Hello {
            token: "tok".into(),
            device_id: "phone".into(),
            name: "Android Phone".into(),
            role: DeviceRole::Android,
            capabilities: vec!["shell".into()],
            version: 1,
        };
        atx.send(WsMessage::Text(serde_json::to_string(&hello).unwrap().into()))
            .await
            .unwrap();

        let android_task = tokio::spawn(async move {
            while let Some(Ok(WsMessage::Text(t))) = arx.next().await {
                if let Ok(Message::ShellReq { rid, from, command, .. }) = serde_json::from_str(&t) {
                    let reply = Message::ShellRes {
                        rid,
                        from: "phone".into(),
                        to: from,
                        ok: true,
                        exit_code: 0,
                        stdout: format!("ran: {command}"),
                        ms: 7,
                    };
                    let _ = atx
                        .send(WsMessage::Text(serde_json::to_string(&reply).unwrap().into()))
                        .await;
                }
            }
        });

        // Wait briefly for socket + relay registration.
        for _ in 0..40 {
            if sock.exists() {
                if let Ok(resp) = send_local_request(&sock, &LocalRequest::Devices).await {
                    if resp
                        .data
                        .as_ref()
                        .and_then(|d| d["online"].as_array())
                        .is_some_and(|a| !a.is_empty())
                    {
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // 4. Call Exec through local Unix socket and verify roundtrip!
        let res = send_local_request(
            &sock,
            &LocalRequest::Exec {
                device: "phone".into(),
                command: "whoami".into(),
                timeout_ms: 5000,
                require_key: false,
            },
        )
        .await
        .unwrap();

        assert!(res.ok, "expected ok response, got {res:?}");
        let data = res.data.unwrap();
        assert_eq!(data["stdout"], "ran: whoami");
        assert_eq!(data["exit_code"], 0);

        // 5. One the settings never named is sent nothing, wherever its name comes from.
        let exec = |device: &str| LocalRequest::Exec {
            device: device.into(),
            command: "whoami".into(),
            timeout_ms: 5000,
            require_key: false,
        };
        let res = send_local_request(&sock, &exec("other")).await.unwrap();
        assert_eq!((res.ok, res.code.as_deref()), (false, Some("no_pair_key")));
        let res = send_local_request(&sock, &LocalRequest::Status).await.unwrap();
        assert_eq!(res.data.unwrap()["keys"], json!({ "phone": { "state": "old", "pending": false } }));

        android_task.abort();
        daemon_task.abort();
        relay_task.abort();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    /// F49: a device that connects after the Sidecar said where it listens still hears it, at once.
    #[tokio::test]
    async fn a_device_that_comes_online_later_hears_where_the_sidecar_listens() {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let tmp_dir = std::env::temp_dir().join(format!("lume-test-{}", Uuid::new_v4()));
        let sock = tmp_dir.join("lume.sock");
        let cfg = DaemonConfig {
            device_id: "desktop".into(),
            device_name: "Desktop".into(),
            token: "tok".into(),
            direct_bind: Some(format!("127.0.0.1:{port}")),
            relay_url: None,
            socket_path: sock.clone(),
            state_file: tmp_dir.join("lume-devices.json"),
            pair_keys: Arc::new(PairKeys::open(tmp_dir.join("pair-keys.json"))),
            headset_mac: None,
            enable_clipboard_watcher: false,
            came_online: Arc::default(),
        };
        let daemon_task = tokio::spawn(async move {
            let _ = run_daemon(cfg).await;
        });
        for _ in 0..80 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        // No device online yet: the broadcast goes nowhere, and is kept.
        let payload = json!({ "host_ips": ["192.168.0.10"], "port": 4785, "protocol": 3 });
        let _ = send_local_request(
            &sock,
            &LocalRequest::BusPublish {
                topic: lume_protocol::SIDECAR_HOSTS_TOPIC.into(),
                payload: payload.clone(),
                to: None,
            },
        )
        .await
        .unwrap();

        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}"))
            .await
            .unwrap();
        let (mut atx, mut arx) = ws.split();
        let hello = Message::Hello {
            token: "tok".into(),
            device_id: "tab".into(),
            name: "Tab".into(),
            role: DeviceRole::Android,
            capabilities: vec![],
            version: 1,
        };
        atx.send(WsMessage::Text(serde_json::to_string(&hello).unwrap().into()))
            .await
            .unwrap();
        let got = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(Ok(WsMessage::Text(t))) = arx.next().await {
                if let Ok(Message::Bus { topic, payload, to, from }) = serde_json::from_str(&t) {
                    return Some((topic, payload, to, from));
                }
            }
            None
        })
        .await
        .expect("the hosts never came")
        .unwrap();
        assert_eq!(got.0, lume_protocol::SIDECAR_HOSTS_TOPIC);
        assert_eq!(got.1, payload);
        assert_eq!(got.2.as_deref(), Some("tab"));
        assert_eq!(got.3, "desktop");

        daemon_task.abort();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_with_a_key_is_never_sent_a_command_in_the_open() {
        let dir = std::env::temp_dir().join(format!("lume-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        std::fs::write(&settings, r#"{"phone_device_id":"phone"}"#).unwrap();
        pair_keys::migrate_legacy(&dir.join("pair-keys.json"), &settings).unwrap();
        let state = DaemonState::new(DaemonConfig {
            device_id: "desktop".into(),
            device_name: "Desktop".into(),
            token: "tok".into(),
            direct_bind: None,
            relay_url: None,
            socket_path: dir.join("lume.sock"),
            state_file: dir.join("lume-devices.json"),
            pair_keys: Arc::new(PairKeys::open(dir.join("pair-keys.json"))),
            headset_mac: None,
            enable_clipboard_watcher: false,
            came_online: Arc::default(),
        });
        let exec = |require_key| LocalRequest::Exec {
            device: "phone".into(),
            command: "whoami".into(),
            timeout_ms: 100,
            require_key,
        };
        let refused = async |require_key| {
            let res = state.handle_local_request(exec(require_key)).await;
            assert_eq!((res.ok, res.sent), (false, Some(false)));
            res.code
        };
        // As it always was: only that nobody is there. Unless who asks wants a key.
        assert_eq!(refused(false).await, None);
        assert_eq!(refused(true).await.as_deref(), Some("no_pair_key"));
        // Somebody there, who takes everything down and never answers.
        let (tx, mut wire) = mpsc::unbounded_channel();
        let info = PeerInfo {
            device_id: "phone".into(),
            name: "Phone".into(),
            role: DeviceRole::Android,
            capabilities: Vec::new(),
            paused: false,
        };
        state.direct_peers.write().await.insert("phone".into(), DirectPeer { conn_id: 1, info, tx });
        let res = state.handle_local_request(exec(false)).await;
        assert_eq!((res.ok, res.sent), (false, Some(true)));
        assert!(wire.recv().await.unwrap().to_string().contains("whoami"));

        let id = [7; 8];
        let key = lume_secure::pair::PairKey::from_bytes([7; 32]);
        state.keys.agree("phone", pair_keys::Keyed { id, key }).unwrap();
        for require_key in [false, true] {
            assert_eq!(refused(require_key).await.as_deref(), Some("no_pair_key"));
        }
        assert!(wire.try_recv().is_err());
        state.keys.promote("phone", &id).unwrap();
        for require_key in [false, true] {
            assert_eq!(refused(require_key).await.as_deref(), Some("seal_failed"));
            let went = wire.recv().await.unwrap().to_string();
            assert!(went.contains("exec_seal") && went.contains("open") && !went.contains("whoami"));
        }
        assert!(wire.try_recv().is_err());
        let publish = LocalRequest::BusPublish {
            topic: "exec_seal".into(),
            payload: json!({}),
            to: None,
        };
        assert!(!state.handle_local_request(publish).await.ok && wire.try_recv().is_err());
        let status = state.handle_local_request(LocalRequest::Status).await.data.unwrap();
        assert_eq!(status["keys"]["phone"], json!({ "state": "keyed", "pending": false }));
        assert_eq!(status["exec_seal"], 1);
        assert!(!status.to_string().contains(&"07".repeat(8)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With a phone from before the keys.
    fn with_phone(dir: &Path) -> DaemonState {
        std::fs::create_dir_all(dir).unwrap();
        let settings = dir.join("settings.json");
        std::fs::write(&settings, r#"{"phone_device_id":"phone"}"#).unwrap();
        pair_keys::migrate_legacy(&dir.join("pair-keys.json"), &settings).unwrap();
        DaemonState::new(DaemonConfig {
            device_id: "desktop".into(),
            device_name: "Desktop".into(),
            token: "tok".into(),
            direct_bind: None,
            relay_url: None,
            socket_path: dir.join("lume.sock"),
            state_file: dir.join("lume-devices.json"),
            pair_keys: Arc::new(PairKeys::open(dir.join("pair-keys.json"))),
            headset_mac: None,
            enable_clipboard_watcher: false,
            came_online: Arc::default(),
        })
    }

    fn agree(state: &DaemonState) {
        let key = pair_keys::Keyed { id: [7; 8], key: lume_secure::pair::PairKey::from_bytes([7; 32]) };
        state.keys.agree("phone", key).unwrap();
        state.keys.promote("phone", &[7; 8]).unwrap();
    }

    /// The phone comes, and what is sent to it.
    async fn comes(state: &DaemonState) -> mpsc::UnboundedReceiver<WsMessage> {
        let (tx, wire) = mpsc::unbounded_channel();
        let info = PeerInfo {
            device_id: "phone".into(),
            name: "Phone".into(),
            role: DeviceRole::Android,
            capabilities: Vec::new(),
            paused: false,
        };
        state.direct_peers.write().await.insert("phone".into(), DirectPeer { conn_id: 1, info, tx });
        wire
    }

    /// Proves the key and gives each request to `say`, whose word goes back if it has one.
    fn answers(
        state: &DaemonState,
        mut wire: mpsc::UnboundedReceiver<WsMessage>,
        mut say: impl FnMut(Value) -> Option<Value> + Send + 'static,
    ) {
        use base64::{Engine, engine::general_purpose::STANDARD as B64};
        use lume_secure::pair::{Handshake, PairKey, Shown};
        fn hex_of<const N: usize>(v: &Value) -> [u8; N] {
            hex::decode(v.as_str().unwrap()).unwrap().try_into().unwrap()
        }
        let sealed = state.sealed.clone();
        tokio::spawn(async move {
            let mut open = HashMap::new();
            while let Some(m) = wire.recv().await {
                let m: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
                if m["topic"] != lume_protocol::EXEC_SEAL_TOPIC {
                    continue;
                }
                let m = &m["payload"];
                let id = m["id"].as_str().unwrap().to_string();
                if m["k"] == "open" {
                    let pc = Shown { point: hex_of(&m["point"]), nonce: hex_of(&m["nonce"]) };
                    let ends = Ends { pc: "desktop", device: "phone" };
                    let shake = Handshake::new(PairKey::from_bytes([7; 32]).for_use(Use::Exec), ends, hex_of(&m["id"]), &pc);
                    let e = lume_secure::Ephemeral::new().unwrap();
                    let mine = Shown { point: e.public, nonce: [4; 32] };
                    open.insert(id.clone(), shake.boxes(&mine, &e.agree(&pc.point).unwrap()));
                    sealed.heard(json!({
                        "k": "ready", "id": id, "nonce": hex::encode(mine.nonce),
                        "point": hex::encode(mine.point), "proof": hex::encode(shake.ready_proof(&mine)),
                    }));
                } else {
                    let (req, res) = open.remove(&id).unwrap();
                    let asked = req.open(B64.decode(m["box"].as_str().unwrap()).unwrap()).unwrap();
                    if let Some(said) = say(serde_json::from_slice(&asked).unwrap()) {
                        let said = B64.encode(res.seal(said.to_string().as_bytes()).unwrap());
                        sealed.heard(json!({ "k": "response", "id": id, "box": said }));
                    }
                }
            }
        });
    }

    fn faster(epoch: i64, seq: i64, on: bool) -> Value {
        json!({ "v": 1, "ok": true, "epoch": epoch, "seq": seq, "available": true, "why": null, "routines": [
            { "id": "apps_faster", "enabled": on, "active": false, "waiting": [] } ] })
    }

    #[tokio::test(start_paused = true)]
    async fn a_change_that_may_have_happened_is_read_and_not_asked_again() {
        let dir = std::env::temp_dir().join(format!("lume-test-{}", Uuid::new_v4()));
        let state = with_phone(&dir);
        agree(&state);
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let wire = comes(&state).await;
        let to = asked.clone();
        answers(&state, wire, move |request| {
            let set = request["type"] == "routine_set";
            to.lock().unwrap().push(request);
            // It did it, and the word was lost.
            (!set).then(|| faster(5, 2, true))
        });
        let res = state.routine_set("phone".into(), "apps_faster".into(), true).await;
        assert_eq!(res.code.as_deref(), Some("timeout"));
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert_eq!(*asked.lock().unwrap(), [
            json!({ "type": "routine_set", "v": 1, "id": "apps_faster", "on": true }),
            json!({ "type": "routines", "v": 1 }),
        ]);
        assert_eq!(state.routines.of("phone").unwrap()["routines"][0]["enabled"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn what_a_relay_makes_up_is_put_right_by_the_device() {
        let dir = std::env::temp_dir().join(format!("lume-test-{}", Uuid::new_v4()));
        let state = with_phone(&dir);
        agree(&state);
        let now = chrono::Utc::now().timestamp_millis();
        let reads = Arc::new(AtomicU64::new(0));
        let silent = Arc::new(AtomicBool::new(false));
        let wire = comes(&state).await;
        let (count, quiet) = (reads.clone(), silent.clone());
        answers(&state, wire, move |request| {
            assert_eq!(request["type"], "routines");
            let n = count.fetch_add(1, Ordering::Relaxed) as i64;
            (!quiet.load(Ordering::Relaxed)).then(|| faster(now, 100 + n, true))
        });
        let publish = async |epoch, seq, on| {
            let bus = Message::Bus { from: "phone".into(), to: None, topic: "routines".into(), payload: faster(epoch, seq, on) };
            state.handle_incoming_message(bus).await;
        };
        let shown = || state.routines.of("phone").map(|s| s["routines"][0]["enabled"] == true);
        let read = || reads.load(Ordering::Relaxed);

        publish(i64::MAX, 1, false).await;
        assert_eq!(shown(), None);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!((shown(), read()), (Some(true), 1));
        tokio::time::sleep(REREAD * 3).await;
        assert_eq!(read(), 1);

        // Beyond every number of the real one, which is refused, asked, and right again.
        publish(now, i64::MAX, false).await;
        assert_eq!(shown(), Some(false));
        for seq in 50..60 {
            publish(now, seq, true).await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!((shown(), read()), (Some(true), 2));
        // Once more right away: it waits its time, and is not forgotten.
        publish(now, i64::MAX, false).await;
        publish(now, 60, true).await;
        tokio::time::sleep(REREAD / 2).await;
        assert_eq!((shown(), read()), (Some(false), 2));
        tokio::time::sleep(REREAD).await;
        assert_eq!((shown(), read()), (Some(true), 3));

        // It doesn't answer: some tries, not for ever.
        tokio::time::sleep(REREAD * 2).await;
        silent.store(true, Ordering::Relaxed);
        publish(now, 1, false).await;
        tokio::time::sleep(REREAD * 20).await;
        assert_eq!(read(), 3 + u64::from(REREADS));
        silent.store(false, Ordering::Relaxed);
        publish(now, 1, false).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(read(), 4 + u64::from(REREADS));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn a_routine_is_never_turned_on_in_the_open() {
        let dir = std::env::temp_dir().join(format!("lume-test-{}", Uuid::new_v4()));
        let state = with_phone(&dir);
        let set = async |id: &str| {
            let req = json!({ "cmd": "routine_set", "device": "phone", "id": id, "on": true });
            let res = state.handle_local_request(serde_json::from_value(req).unwrap()).await;
            assert!(!res.ok);
            res.code.unwrap()
        };
        assert_eq!(set("../x").await, "unknown_routine");
        // From before the keys: a command still goes in the open there, this never does.
        assert_eq!(set("apps_faster").await, "no_pair_key");
        agree(&state);
        assert_eq!(set("apps_faster").await, "offline");
        let mut wire = comes(&state).await;
        let before = tokio::time::Instant::now();
        // It never proved the key: nothing was asked, and nothing changed.
        assert_eq!(set("apps_faster").await, "offline");
        assert!(before.elapsed() <= ROUTINE_MAX + Duration::from_millis(50));
        let went = wire.recv().await.unwrap().to_string();
        assert!(went.contains("exec_seal") && went.contains("open") && !went.contains("apps_faster"));

        // What is published is taken from one that is there, and is no request.
        let said = json!({ "v": 1, "epoch": 5, "seq": 1, "available": true, "why": null, "routines": [
            { "id": "apps_faster", "enabled": true, "active": false, "waiting": [] } ] });
        let publish = |from: &str| Message::Bus { from: from.into(), to: None, topic: "routines".into(), payload: said.clone() };
        state.handle_incoming_message(publish("nobody")).await;
        state.handle_incoming_message(publish("phone")).await;
        assert!(state.routines.of("nobody").is_none());
        assert_eq!(state.routines.of("phone").unwrap()["name"], "Phone");
        state.direct_peers.write().await.clear();
        state.persist_state_file().await;
        assert_eq!(state.routines.of("phone").unwrap()["reachable"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
