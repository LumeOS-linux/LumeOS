// SPDX-License-Identifier: GPL-3.0-or-later
//! Bluetooth adapter management and `org.bluez.Agent1` pairing over BlueZ D-Bus.
//!
//! Complements `lume_shell_core::bluetooth` (which covers power, discovery,
//! live device watching, connect/disconnect/forget and cancel_pairing):
//! this module adds adapter details (alias, discoverable, live adapter watch)
//! and a per-pairing `org.bluez.Agent1` so PIN/passkey/confirmation prompts
//! work directly in Settings without stealing the shell's default agent.

use std::collections::HashMap;
use std::fmt;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::{mpsc, oneshot};
use zbus::names::InterfaceName;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

const BLUEZ: &str = "org.bluez";
const BLUEZ_ROOT: &str = "/org/bluez";
const ADAPTER_IFACE: &str = "org.bluez.Adapter1";
const DEVICE_IFACE: &str = "org.bluez.Device1";
const AGENT_MGR_IFACE: &str = "org.bluez.AgentManager1";
const AGENT_CAPABILITY: &str = "KeyboardDisplay";

const DEBOUNCE: Duration = Duration::from_millis(200);
const DEBOUNCE_MAX: Duration = Duration::from_millis(600);
/// Response timeout for interactive agent prompts (`bluez_agent.py` uses 60 s).
const PROMPT_TIMEOUT: Duration = Duration::from_secs(60);

static AGENT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Default Bluetooth adapter state shown in the hero card of Settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdapterInfo {
    pub present: bool,
    pub powered: bool,
    pub alias: String,
    pub discoverable: bool,
    pub discovering: bool,
}

/// Device category used to pick a symbolic icon (BluetoothPage.qml `deviceIcon`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceIconKind {
    Keyboard,
    Mouse,
    Audio,
    Phone,
    Computer,
    Generic,
}

/// Maps BlueZ's `Device1.Icon` name to a Settings device icon category.
pub fn device_icon_kind(icon: &str) -> DeviceIconKind {
    let i = icon.to_ascii_lowercase();
    if i.contains("keyboard") {
        DeviceIconKind::Keyboard
    } else if i.contains("mouse") {
        DeviceIconKind::Mouse
    } else if i.contains("audio") || i.contains("headphone") || i.contains("headset") {
        DeviceIconKind::Audio
    } else if i.contains("phone") {
        DeviceIconKind::Phone
    } else if i.contains("computer") || i.contains("laptop") {
        DeviceIconKind::Computer
    } else {
        DeviceIconKind::Generic
    }
}

/// Extracts a colon-separated MAC from a BlueZ device object path
/// (`/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF` -> `AA:BB:CC:DD:EE:FF`).
pub fn mac_from_device_path(path: &str) -> String {
    if let Some(rest) = path.rsplit('/').next().and_then(|seg| seg.strip_prefix("dev_"))
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_hexdigit() || b == b'_')
    {
        return rest.replace('_', ":");
    }
    path.to_string()
}

/// Formats a numeric Bluetooth passkey as a 6-digit zero-padded string.
pub fn format_passkey(passkey: u32) -> String {
    format!("{passkey:06}")
}

/// Parses a user-entered passkey (0..=999999).
pub fn parse_passkey(raw: &str) -> Result<u32, &'static str> {
    let t = raw.trim();
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Invalid passkey");
    }
    let v: u32 = t.parse().map_err(|_| "Invalid passkey")?;
    if v > 999_999 {
        return Err("Passkey must be at most 6 digits");
    }
    Ok(v)
}

/// Unique D-Bus object path for a per-pairing agent instance.
pub fn agent_object_path(pid: u32, seq: u64) -> String {
    format!("/org/lume/settings/btagent_{pid}_{seq}")
}

/// Maps a BlueZ pairing error string to the user-facing message shown in the
/// pairing error card (Bluetooth.qml `pairProc`).
pub fn classify_pair_error(err: &str) -> String {
    let lower = err.to_ascii_lowercase();
    if lower.contains("authenticationfailed") || lower.contains("authentication failed") {
        return "Incorrect code — try again.".to_string();
    }
    // Strip common BlueZ D-Bus prefixes for a concise reason.
    let detail = err
        .trim()
        .strip_prefix("org.bluez.Error.")
        .or_else(|| err.trim().strip_prefix("Failed to pair:"))
        .unwrap_or(err.trim())
        .trim();
    if detail.is_empty() {
        "Pairing failed.".to_string()
    } else {
        format!("Pairing failed: {detail}")
    }
}

/// Maps a connect/disconnect/forget error to a short status line.
pub fn classify_action_error(action: &str, err: &str) -> String {
    if err.eq_ignore_ascii_case("timed out") {
        return "Timed out".to_string();
    }
    match action {
        "connect" => "Couldn\u{2019}t connect".to_string(),
        "disconnect" => "Disconnect failed".to_string(),
        "unpair" => "Couldn\u{2019}t remove".to_string(),
        _ => "Failed".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Adapter reads, writes and live watch

type Props = HashMap<String, OwnedValue>;

fn prop_str(props: &Props, key: &str) -> String {
    props.get(key).and_then(|v| String::try_from(v.try_clone().ok()?).ok()).unwrap_or_default()
}

fn prop_bool(props: &Props, key: &str) -> bool {
    props.get(key).and_then(|v| bool::try_from(v.try_clone().ok()?).ok()).unwrap_or(false)
}

async fn managed_objects(conn: &zbus::Connection) -> Option<zbus::fdo::ManagedObjects> {
    let builder = zbus::fdo::ObjectManagerProxy::builder(conn)
        .destination(BLUEZ)
        .and_then(|b| b.path("/"))
        .map(|b| b.cache_properties(zbus::proxy::CacheProperties::No))
        .ok()?;
    let om = builder.build().await.ok()?;
    om.get_managed_objects().await.ok()
}

fn find_iface<'a>(
    ifaces: &'a HashMap<zbus::names::OwnedInterfaceName, Props>,
    name: &str,
) -> Option<&'a Props> {
    ifaces.iter().find_map(|(k, v)| (k.as_str() == name).then_some(v))
}

async fn default_adapter_path(conn: &zbus::Connection) -> Result<String, String> {
    let objects = managed_objects(conn).await.ok_or_else(|| "BlueZ unavailable".to_string())?;
    let mut adapters: Vec<String> = objects
        .into_iter()
        .filter_map(|(path, ifaces)| find_iface(&ifaces, ADAPTER_IFACE).is_some().then(|| path.as_str().to_string()))
        .collect();
    adapters.sort();
    adapters.into_iter().next().ok_or_else(|| "No Bluetooth adapter found".to_string())
}

async fn read_adapter_on(conn: &zbus::Connection) -> AdapterInfo {
    let Some(objects) = managed_objects(conn).await else { return AdapterInfo::default() };
    let mut adapters: Vec<(String, AdapterInfo)> = Vec::new();
    for (path, ifaces) in &objects {
        let Some(a) = find_iface(ifaces, ADAPTER_IFACE) else { continue };
        let alias = prop_str(a, "Alias");
        let name = if alias.is_empty() { prop_str(a, "Name") } else { alias };
        adapters.push((
            path.as_str().to_string(),
            AdapterInfo {
                present: true,
                powered: prop_bool(a, "Powered"),
                alias: name,
                discoverable: prop_bool(a, "Discoverable"),
                discovering: prop_bool(a, "Discovering"),
            },
        ));
    }
    adapters.sort_by(|a, b| a.0.cmp(&b.0));
    adapters.into_iter().next().map(|(_, info)| info).unwrap_or_default()
}

async fn set_property(
    conn: &zbus::Connection,
    path: &str,
    iface: &'static str,
    prop: &str,
    value: Value<'_>,
) -> Result<(), String> {
    let proxy = zbus::fdo::PropertiesProxy::builder(conn)
        .destination(BLUEZ)
        .and_then(|b| b.path(path))
        .map_err(|e| e.to_string())?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .map_err(|e| e.to_string())?;
    proxy
        .set(InterfaceName::from_static_str_unchecked(iface).into(), prop, value)
        .await
        .map_err(|e| e.to_string())
}

/// Reads the default Bluetooth adapter's current state once.
pub async fn read_adapter() -> AdapterInfo {
    let Ok(conn) = zbus::Connection::system().await else { return AdapterInfo::default() };
    read_adapter_on(&conn).await
}

/// Sets the default adapter's alias (`org.bluez.Adapter1.Alias`, equivalent to
/// `bluetoothctl system-alias <alias>`).
pub async fn set_alias(alias: &str) -> Result<(), String> {
    let conn = zbus::Connection::system().await.map_err(|e| e.to_string())?;
    let adapter = default_adapter_path(&conn).await?;
    set_property(&conn, &adapter, ADAPTER_IFACE, "Alias", Value::from(alias)).await
}

/// Sets the default adapter's discoverable mode (`org.bluez.Adapter1.Discoverable`,
/// equivalent to `bluetoothctl discoverable on|off`).
pub async fn set_discoverable(on: bool) -> Result<(), String> {
    let conn = zbus::Connection::system().await.map_err(|e| e.to_string())?;
    let adapter = default_adapter_path(&conn).await?;
    set_property(&conn, &adapter, ADAPTER_IFACE, "Discoverable", Value::from(on)).await
}

struct AdapterWatchStream {
    rx: mpsc::Receiver<AdapterInfo>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for AdapterWatchStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl futures_util::Stream for AdapterWatchStream {
    type Item = AdapterInfo;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

/// Streams changes to the default adapter (`Powered`, `Alias`, `Discoverable`,
/// `Discovering`, hotplug) using BlueZ D-Bus signals. Aborts immediately on drop.
pub fn watch_adapter() -> impl futures_util::Stream<Item = AdapterInfo> + Unpin + Send + 'static {
    let (tx, rx) = mpsc::channel(4);
    let task = tokio::spawn(async move {
        let mut last: Option<AdapterInfo> = None;
        loop {
            let Ok(conn) = zbus::Connection::system().await else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let initial = read_adapter_on(&conn).await;
            if last.as_ref() != Some(&initial) {
                last = Some(initial.clone());
                if tx.send(initial).await.is_err() {
                    return;
                }
            }
            let om_rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender(BLUEZ)
                .and_then(|r| r.interface("org.freedesktop.DBus.ObjectManager"))
                .map(|r| r.build());
            // Filter PropertiesChanged to Adapter1 so device RSSI/advertising traffic never wakes this watch.
            let props_rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender(BLUEZ)
                .and_then(|r| r.interface("org.freedesktop.DBus.Properties"))
                .and_then(|r| r.member("PropertiesChanged"))
                .and_then(|r| r.arg(0, ADAPTER_IFACE))
                .map(|r| r.build());
            let (Ok(om_rule), Ok(props_rule)) = (om_rule, props_rule) else { return };
            let (Ok(om_stream), Ok(props_stream)) = (
                zbus::MessageStream::for_match_rule(om_rule, &conn, Some(32)).await,
                zbus::MessageStream::for_match_rule(props_rule, &conn, Some(32)).await,
            ) else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let mut stream = futures_util::stream::select(om_stream, props_stream);
            while let Some(Ok(_)) = stream.next().await {
                let deadline = tokio::time::Instant::now() + DEBOUNCE_MAX;
                loop {
                    let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remain.is_zero() {
                        break;
                    }
                    match tokio::time::timeout(DEBOUNCE.min(remain), stream.next()).await {
                        Ok(Some(Ok(_))) => continue,
                        Ok(Some(Err(_))) | Ok(None) => break,
                        Err(_) => break,
                    }
                }
                let next = read_adapter_on(&conn).await;
                if last.as_ref() != Some(&next) {
                    last = Some(next.clone());
                    if tx.send(next).await.is_err() {
                        return;
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    AdapterWatchStream { rx, task }
}

// ---------------------------------------------------------------------------
// Per-pairing org.bluez.Agent1 over BlueZ D-Bus

/// Pairing prompt variants corresponding to `org.bluez.Agent1` / `bluez_agent.py`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptKind {
    Pin,
    Passkey,
    DisplayPin { pincode: String },
    DisplayPasskey { passkey: String, entered: u16 },
    Confirm { passkey: String },
    Authorize,
}

/// Active pairing prompt delivered by BlueZ's agent callbacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairPrompt {
    /// Present when BlueZ is awaiting a reply (`None` for display-only prompts).
    pub id: Option<u64>,
    pub device_mac: String,
    pub kind: PromptKind,
}

/// Reply sent from the UI back to an awaiting `org.bluez.Agent1` method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentReply {
    Pin(String),
    Passkey(u32),
    Accept,
    Reject,
}

/// Events produced during a `pair_with_agent` session.
#[derive(Debug, Clone)]
pub enum PairEvent {
    Ready(PairResponder),
    Prompt(PairPrompt),
    Cancel,
    Finished(Result<(), String>),
}

struct AgentShared {
    tx: mpsc::UnboundedSender<PairEvent>,
    pending: Mutex<HashMap<u64, oneshot::Sender<AgentReply>>>,
    next_id: AtomicU64,
}

impl AgentShared {
    fn new(tx: mpsc::UnboundedSender<PairEvent>) -> Self {
        Self { tx, pending: Mutex::new(HashMap::new()), next_id: AtomicU64::new(0) }
    }

    fn register_waiter(&self) -> (u64, oneshot::Receiver<AgentReply>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (reply_tx, reply_rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, reply_tx);
        (id, reply_rx)
    }

    fn clear_waiter(&self, id: u64) {
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    }

    fn respond(&self, id: u64, reply: AgentReply) -> bool {
        let tx = self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        tx.is_some_and(|ch| ch.send(reply).is_ok())
    }

    fn reject_all(&self) {
        let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        for (_, ch) in map.drain() {
            let _ = ch.send(AgentReply::Reject);
        }
    }

    fn cancel_all(&self) {
        // Dropping senders unblocks awaiting handlers with Canceled.
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Handle allowing the UI to reply to or reject an active `org.bluez.Agent1` prompt.
#[derive(Clone)]
pub struct PairResponder {
    shared: Arc<AgentShared>,
}

impl fmt::Debug for PairResponder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairResponder").finish()
    }
}

impl PairResponder {
    pub fn respond(&self, id: u64, reply: AgentReply) -> bool {
        self.shared.respond(id, reply)
    }

    pub fn reject_all(&self) {
        self.shared.reject_all();
    }
}

#[derive(zbus::DBusError, Debug)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

struct BluezAgent {
    shared: Arc<AgentShared>,
}

impl BluezAgent {
    async fn wait_reply(&self, id: u64, rx: oneshot::Receiver<AgentReply>, reject_msg: &str) -> Result<AgentReply, AgentError> {
        match tokio::time::timeout(PROMPT_TIMEOUT, rx).await {
            Ok(Ok(AgentReply::Reject)) => Err(AgentError::Rejected(reject_msg.to_string())),
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(_)) => Err(AgentError::Canceled("Pairing canceled".to_string())),
            Err(_) => {
                self.shared.clear_waiter(id);
                let _ = self.shared.tx.send(PairEvent::Cancel);
                Err(AgentError::Rejected("Timeout waiting for response".to_string()))
            }
        }
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl BluezAgent {
    #[zbus(name = "Release")]
    async fn release(&self) {
        self.shared.cancel_all();
        let _ = self.shared.tx.send(PairEvent::Cancel);
    }

    #[zbus(name = "RequestPinCode")]
    async fn request_pin_code(&self, device: ObjectPath<'_>) -> Result<String, AgentError> {
        let (id, rx) = self.shared.register_waiter();
        let _ = self.shared.tx.send(PairEvent::Prompt(PairPrompt {
            id: Some(id),
            device_mac: mac_from_device_path(device.as_str()),
            kind: PromptKind::Pin,
        }));
        match self.wait_reply(id, rx, "PIN rejected").await? {
            AgentReply::Pin(pin) => Ok(pin),
            _ => Err(AgentError::Rejected("Invalid PIN reply".to_string())),
        }
    }

    #[zbus(name = "RequestPasskey")]
    async fn request_passkey(&self, device: ObjectPath<'_>) -> Result<u32, AgentError> {
        let (id, rx) = self.shared.register_waiter();
        let _ = self.shared.tx.send(PairEvent::Prompt(PairPrompt {
            id: Some(id),
            device_mac: mac_from_device_path(device.as_str()),
            kind: PromptKind::Passkey,
        }));
        match self.wait_reply(id, rx, "Passkey rejected").await? {
            AgentReply::Passkey(code) => Ok(code),
            _ => Err(AgentError::Rejected("Invalid passkey reply".to_string())),
        }
    }

    #[zbus(name = "DisplayPasskey")]
    async fn display_passkey(&self, device: ObjectPath<'_>, passkey: u32, entered: u16) {
        let _ = self.shared.tx.send(PairEvent::Prompt(PairPrompt {
            id: None,
            device_mac: mac_from_device_path(device.as_str()),
            kind: PromptKind::DisplayPasskey { passkey: format_passkey(passkey), entered },
        }));
    }

    #[zbus(name = "DisplayPinCode")]
    async fn display_pin_code(&self, device: ObjectPath<'_>, pincode: String) {
        let _ = self.shared.tx.send(PairEvent::Prompt(PairPrompt {
            id: None,
            device_mac: mac_from_device_path(device.as_str()),
            kind: PromptKind::DisplayPin { pincode },
        }));
    }

    #[zbus(name = "RequestConfirmation")]
    async fn request_confirmation(&self, device: ObjectPath<'_>, passkey: u32) -> Result<(), AgentError> {
        let (id, rx) = self.shared.register_waiter();
        let _ = self.shared.tx.send(PairEvent::Prompt(PairPrompt {
            id: Some(id),
            device_mac: mac_from_device_path(device.as_str()),
            kind: PromptKind::Confirm { passkey: format_passkey(passkey) },
        }));
        match self.wait_reply(id, rx, "Confirmation rejected").await? {
            AgentReply::Accept => Ok(()),
            _ => Err(AgentError::Rejected("Confirmation rejected".to_string())),
        }
    }

    #[zbus(name = "RequestAuthorization")]
    async fn request_authorization(&self, device: ObjectPath<'_>) -> Result<(), AgentError> {
        let (id, rx) = self.shared.register_waiter();
        let _ = self.shared.tx.send(PairEvent::Prompt(PairPrompt {
            id: Some(id),
            device_mac: mac_from_device_path(device.as_str()),
            kind: PromptKind::Authorize,
        }));
        match self.wait_reply(id, rx, "Authorization rejected").await? {
            AgentReply::Accept => Ok(()),
            _ => Err(AgentError::Rejected("Authorization rejected".to_string())),
        }
    }

    #[zbus(name = "AuthorizeService")]
    async fn authorize_service(&self, _device: ObjectPath<'_>, _uuid: String) -> Result<(), AgentError> {
        // Auto-allow services on already paired devices, matching bluez_agent.py.
        Ok(())
    }

    #[zbus(name = "Cancel")]
    async fn cancel(&self) {
        self.shared.cancel_all();
        let _ = self.shared.tx.send(PairEvent::Cancel);
    }
}

async fn find_device_path(conn: &zbus::Connection, mac: &str) -> Result<String, String> {
    let objects = managed_objects(conn).await.ok_or_else(|| "BlueZ unavailable".to_string())?;
    for (path, ifaces) in objects {
        let Some(d) = find_iface(&ifaces, DEVICE_IFACE) else { continue };
        if prop_str(d, "Address").eq_ignore_ascii_case(mac) {
            return Ok(path.as_str().to_string());
        }
    }
    Err(format!("Device {mac} not found"))
}

async fn run_pair_session(mac: String, shared: Arc<AgentShared>, done: Arc<AtomicBool>) {
    let seq = AGENT_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let agent_path = agent_object_path(std::process::id(), seq);

    let result: Result<(), String> = async {
        // Dedicated connection so RegisterAgent scopes cleanly to this pairing
        // without calling RequestDefaultAgent (never disturbs the shell's agent).
        let conn = zbus::connection::Builder::system()
            .map_err(|e| e.to_string())?
            .serve_at(agent_path.as_str(), BluezAgent { shared: shared.clone() })
            .map_err(|e| e.to_string())?
            .build()
            .await
            .map_err(|e| e.to_string())?;

        let obj_path = ObjectPath::try_from(agent_path.as_str()).map_err(|e| e.to_string())?;
        conn.call_method(Some(BLUEZ), BLUEZ_ROOT, Some(AGENT_MGR_IFACE), "RegisterAgent", &(obj_path.clone(), AGENT_CAPABILITY))
            .await
            .map_err(|e| e.to_string())?;

        let _ = shared.tx.send(PairEvent::Ready(PairResponder { shared: shared.clone() }));

        let pair_res: Result<(), String> = async {
            let dev_path = find_device_path(&conn, &mac).await?;
            // No deadline: pairing waits on user interaction on the device or prompt.
            conn.call_method(Some(BLUEZ), dev_path.as_str(), Some(DEVICE_IFACE), "Pair", &())
                .await
                .map_err(|e| e.to_string())?;
            set_property(&conn, &dev_path, DEVICE_IFACE, "Trusted", Value::from(true)).await?;
            Ok(())
        }
        .await;

        let _ = conn
            .call_method(Some(BLUEZ), BLUEZ_ROOT, Some(AGENT_MGR_IFACE), "UnregisterAgent", &(obj_path,))
            .await;

        pair_res
    }
    .await;

    done.store(true, Ordering::Release);
    shared.cancel_all();
    let _ = shared.tx.send(PairEvent::Finished(result));
}

struct PairStream {
    rx: mpsc::UnboundedReceiver<PairEvent>,
    shared: Arc<AgentShared>,
    done: Arc<AtomicBool>,
    mac: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for PairStream {
    fn drop(&mut self) {
        self.shared.reject_all();
        self.task.abort();
        // If aborted before BlueZ completed pairing, ask BlueZ to cancel on the controller too.
        if !self.done.load(Ordering::Acquire) {
            let mac = self.mac.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let Ok(conn) = zbus::Connection::system().await else { return };
                    let Ok(dev_path) = find_device_path(&conn, &mac).await else { return };
                    let _ = conn.call_method(Some(BLUEZ), dev_path.as_str(), Some(DEVICE_IFACE), "CancelPairing", &()).await;
                });
            }
        }
    }
}

impl futures_util::Stream for PairStream {
    type Item = PairEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

/// Pairs and trusts `mac` while hosting a per-connection `org.bluez.Agent1`.
/// Dropping the stream cancels the pairing and unregisters the agent.
pub fn pair_with_agent(mac: String) -> impl futures_util::Stream<Item = PairEvent> + Unpin + Send + 'static {
    let (tx, rx) = mpsc::unbounded_channel();
    let shared = Arc::new(AgentShared::new(tx));
    let done = Arc::new(AtomicBool::new(false));
    let task = tokio::spawn(run_pair_session(mac.clone(), shared.clone(), done.clone()));
    PairStream { rx, shared, done, mac, task }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_mac_from_bluez_path() {
        assert_eq!(mac_from_device_path("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF"), "AA:BB:CC:DD:EE:FF");
        assert_eq!(mac_from_device_path("/org/bluez/hci1/dev_01_23_45_67_89_ab"), "01:23:45:67:89:ab");
        assert_eq!(mac_from_device_path("AA:BB:CC:DD:EE:FF"), "AA:BB:CC:DD:EE:FF");
        assert_eq!(mac_from_device_path("/org/bluez/hci0/dev_"), "/org/bluez/hci0/dev_");
    }

    #[test]
    fn formats_and_parses_passkey() {
        assert_eq!(format_passkey(42), "000042");
        assert_eq!(format_passkey(123_456), "123456");
        assert_eq!(parse_passkey("000042"), Ok(42));
        assert_eq!(parse_passkey(" 999999 "), Ok(999_999));
        assert!(parse_passkey("").is_err());
        assert!(parse_passkey("12ab").is_err());
        assert!(parse_passkey("1000000").is_err());
    }

    #[test]
    fn classifies_pair_errors() {
        assert_eq!(
            classify_pair_error("org.bluez.Error.AuthenticationFailed: Authentication Failed"),
            "Incorrect code — try again."
        );
        assert_eq!(
            classify_pair_error("org.bluez.Error.ConnectionAttemptFailed: Page Timeout"),
            "Pairing failed: ConnectionAttemptFailed: Page Timeout"
        );
        assert_eq!(classify_pair_error(""), "Pairing failed.");
    }

    #[test]
    fn classifies_action_errors() {
        assert_eq!(classify_action_error("connect", "Timed out"), "Timed out");
        assert_eq!(classify_action_error("connect", "br-connection-page-timeout"), "Couldn\u{2019}t connect");
        assert_eq!(classify_action_error("disconnect", "failed"), "Disconnect failed");
        assert_eq!(classify_action_error("unpair", "failed"), "Couldn\u{2019}t remove");
    }

    #[test]
    fn classifies_device_icons() {
        assert_eq!(device_icon_kind("input-keyboard"), DeviceIconKind::Keyboard);
        assert_eq!(device_icon_kind("input-mouse"), DeviceIconKind::Mouse);
        assert_eq!(device_icon_kind("audio-headset"), DeviceIconKind::Audio);
        assert_eq!(device_icon_kind("audio-headphones"), DeviceIconKind::Audio);
        assert_eq!(device_icon_kind("audio-card"), DeviceIconKind::Audio);
        assert_eq!(device_icon_kind("phone"), DeviceIconKind::Phone);
        assert_eq!(device_icon_kind("computer"), DeviceIconKind::Computer);
        assert_eq!(device_icon_kind(""), DeviceIconKind::Generic);
    }

    #[test]
    fn builds_valid_agent_object_path() {
        let p = agent_object_path(1234, 7);
        assert_eq!(p, "/org/lume/settings/btagent_1234_7");
        assert!(ObjectPath::try_from(p.as_str()).is_ok());
    }
}
