//! Bluetooth from BlueZ over D-Bus: the adapter's power, connected devices
//! (with battery from BlueZ Battery1 or UPower fallback), live device watching
//! while the Bluetooth island is open, and BlueZ adapter/device actions.

use std::collections::HashMap;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, watch};
use zbus::names::InterfaceName;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use crate::dbus::{self, Changes};
use crate::hypr::publish;

const BLUEZ: &str = "org.bluez";
const BLUEZ_ROOT: &str = "/org/bluez";
const ADAPTER_IFACE: &str = "org.bluez.Adapter1";
const DEVICE_IFACE: &str = "org.bluez.Device1";
const BATTERY_IFACE: &str = "org.bluez.Battery1";
const AGENT_MGR_IFACE: &str = "org.bluez.AgentManager1";
const AGENT_PATH: &str = "/org/lumeos/BluezAgent";
const AGENT_CAPABILITY: &str = "KeyboardDisplay";
const UPOWER: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_DEV_IFACE: &str = "org.freedesktop.UPower.Device";

const DEBOUNCE: Duration = Duration::from_millis(200);
const DEBOUNCE_MAX: Duration = Duration::from_millis(600);
/// Watchdog for connect / disconnect / forget (Bluetooth.qml `actionWatchdog`).
const ACTION_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum discovery window (Bluetooth.qml `bluetoothctl --timeout 120 scan on`).
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub mac: String,
    pub name: String,
    pub icon: String,
    /// 0 to 100, when the device reports it.
    pub battery: Option<u8>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub present: bool,
    pub powered: bool,
    pub connected: Vec<Device>,
    pub discovering: bool,
}

/// A paired or discovered BlueZ device, streamed only while the Bluetooth
/// island is open.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub mac: String,
    pub name: String,
    pub icon: String,
    pub paired: bool,
    pub connected: bool,
    /// 0 to 100, when reported by BlueZ Battery1 or UPower.
    pub battery: Option<u8>,
    /// Whether UPower reports the device as charging (or pending-charge).
    pub charging: bool,
    /// Last advertised RSSI in dBm, if present.
    pub rssi: Option<i16>,
}

/// Whether `icon` identifies an audio device (Bluetooth.qml `isAudioIcon`).
pub fn is_audio_icon(icon: &str) -> bool {
    let i = icon.to_ascii_lowercase();
    i.contains("audio") || i.contains("headset") || i.contains("headphone") || i.contains("speaker")
}

/// Whether `icon` identifies a headset or headphones (Bluetooth.qml `isHeadsetIcon`).
pub fn is_headset_icon(icon: &str) -> bool {
    let i = icon.to_ascii_lowercase();
    i.contains("headset") || i.contains("headphone")
}

struct UpowerInfo {
    percentage: Option<u8>,
    charging: bool,
}

/// Queries UPower lazily (one `EnumerateDevices` call) for Bluetooth devices
/// matched by MAC in their object path (`:` replaced with `o` or `_`).
async fn upower_batteries(conn: &zbus::Connection, macs: &[&str]) -> HashMap<String, UpowerInfo> {
    let mut out = HashMap::new();
    if macs.is_empty() {
        return out;
    }
    let upower = conn
        .call_method(Some(UPOWER), UPOWER_PATH, Some(UPOWER), "EnumerateDevices", &())
        .await
        .ok()
        .and_then(|m| m.body().deserialize::<Vec<OwnedObjectPath>>().ok())
        .unwrap_or_default();
    if upower.is_empty() {
        return out;
    }
    for &mac in macs {
        let lower = mac.to_ascii_lowercase();
        let key_o = lower.replace(':', "o");
        let key_u = lower.replace(':', "_");
        let Some(p) = upower.iter().find(|p| {
            let s = p.as_str().to_ascii_lowercase();
            s.contains(&key_o) || s.contains(&key_u)
        }) else {
            continue;
        };
        let props = dbus::props(conn, UPOWER, p.as_str(), UPOWER_DEV_IFACE).await;
        let percentage = props
            .get("Percentage")
            .and_then(|v| f64::try_from(v.try_clone().ok()?).ok())
            .map(|v| v.round().clamp(0.0, 100.0) as u8);
        // UPower states: 1 charging, 5 pending-charge.
        let state = dbus::u(&props, "State");
        let charging = state == 1 || state == 5;
        out.insert(mac.to_string(), UpowerInfo { percentage, charging });
    }
    out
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

fn iface<'a>(
    ifaces: &'a HashMap<zbus::names::OwnedInterfaceName, HashMap<String, OwnedValue>>,
    name: &str,
) -> Option<&'a HashMap<String, OwnedValue>> {
    ifaces.iter().find_map(|(k, v)| (k.as_str() == name).then_some(v))
}

fn device_name(props: &HashMap<String, OwnedValue>, fallback_mac: &str) -> String {
    let alias = dbus::s(props, "Alias");
    if !alias.is_empty() {
        return alias;
    }
    let name = dbus::s(props, "Name");
    if !name.is_empty() {
        return name;
    }
    fallback_mac.to_string()
}

async fn read(conn: &zbus::Connection) -> State {
    let Some(objects) = managed_objects(conn).await else { return State::default() };
    let mut state = State::default();
    for ifaces in objects.values() {
        if let Some(a) = iface(ifaces, ADAPTER_IFACE) {
            state.present = true;
            state.powered |= dbus::b(a, "Powered");
            state.discovering |= dbus::b(a, "Discovering");
        }
        let Some(d) = iface(ifaces, DEVICE_IFACE) else { continue };
        if !dbus::b(d, "Connected") {
            continue;
        }
        let mac = dbus::s(d, "Address");
        let name = device_name(d, &mac);
        state.connected.push(Device {
            mac,
            name,
            icon: dbus::s(d, "Icon"),
            battery: iface(ifaces, BATTERY_IFACE).map(|b| dbus::y(b, "Percentage")),
        });
    }
    // HID devices (Apple keyboards) report their battery to UPower only.
    let missing: Vec<&str> = state.connected.iter().filter(|d| d.battery.is_none()).map(|d| d.mac.as_str()).collect();
    if !missing.is_empty() {
        let up = upower_batteries(conn, &missing).await;
        for d in state.connected.iter_mut().filter(|d| d.battery.is_none()) {
            if let Some(info) = up.get(&d.mac) {
                d.battery = info.percentage;
            }
        }
    }
    state.connected.sort_by(|a, b| a.name.cmp(&b.name));
    state
}

async fn read_known(conn: &zbus::Connection) -> Vec<Known> {
    let Some(objects) = managed_objects(conn).await else { return Vec::new() };
    let mut items = Vec::new();
    for ifaces in objects.values() {
        let Some(d) = iface(ifaces, DEVICE_IFACE) else { continue };
        let mac = dbus::s(d, "Address");
        if mac.is_empty() {
            continue;
        }
        let name = device_name(d, &mac);
        let rssi = d.get("RSSI").and_then(|v| i16::try_from(v.try_clone().ok()?).ok());
        items.push(Known {
            mac,
            name,
            icon: dbus::s(d, "Icon"),
            paired: dbus::b(d, "Paired"),
            connected: dbus::b(d, "Connected"),
            battery: iface(ifaces, BATTERY_IFACE).map(|b| dbus::y(b, "Percentage")),
            charging: false,
            rssi,
        });
    }
    // Check UPower for connected devices (missing battery + charging state).
    let connected_macs: Vec<&str> = items.iter().filter(|d| d.connected).map(|d| d.mac.as_str()).collect();
    if !connected_macs.is_empty() {
        let up = upower_batteries(conn, &connected_macs).await;
        for d in items.iter_mut().filter(|d| d.connected) {
            if let Some(info) = up.get(&d.mac) {
                if d.battery.is_none() {
                    d.battery = info.percentage;
                }
                d.charging = info.charging;
            }
        }
    }
    // Order: connected, paired, discovered (Bluetooth.qml), tie-broken by name then MAC.
    items.sort_by(|a, b| {
        let rank = |d: &Known| if d.connected { 0u8 } else if d.paired { 1 } else { 2 };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            .then_with(|| a.mac.cmp(&b.mac))
    });
    items
}

pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    tokio::spawn(async move {
        loop {
            let Ok(conn) = zbus::Connection::system().await else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let _ = ensure_agent_registered(&conn).await;
            publish(&tx, read(&conn).await);
            let Some(mut changes) = Changes::new(&conn, BLUEZ, DEBOUNCE).await else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            while changes.next().await.is_some() {
                publish(&tx, read(&conn).await);
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    rx
}

/// Stream returned by [`watch_devices`]; aborts its watcher task immediately
/// when dropped so closing the island leaves zero background work.
struct WatchStream {
    rx: mpsc::Receiver<Vec<Known>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for WatchStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl futures_util::Stream for WatchStream {
    type Item = Vec<Known>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

/// Streams all known BlueZ devices (paired + discovered) for as long as the
/// stream is alive. Listens to ObjectManager `InterfacesAdded`/`InterfacesRemoved`
/// and `PropertiesChanged` from `org.bluez`, debounced by ~200 ms.
pub fn watch_devices() -> impl futures_util::Stream<Item = Vec<Known>> + Unpin + Send + 'static {
    let (tx, rx) = mpsc::channel(4);
    let task = tokio::spawn(async move {
        let mut last: Option<Vec<Known>> = None;
        loop {
            let Ok(conn) = zbus::Connection::system().await else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let initial = read_known(&conn).await;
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
            let props_rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender(BLUEZ)
                .and_then(|r| r.interface("org.freedesktop.DBus.Properties"))
                .and_then(|r| r.member("PropertiesChanged"))
                .map(|r| r.build());
            let (Ok(om_rule), Ok(props_rule)) = (om_rule, props_rule) else { return };
            let (Ok(om_stream), Ok(props_stream)) = (
                zbus::MessageStream::for_match_rule(om_rule, &conn, Some(64)).await,
                zbus::MessageStream::for_match_rule(props_rule, &conn, Some(64)).await,
            ) else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let mut stream = futures_util::stream::select(om_stream, props_stream);
            while let Some(Ok(_)) = stream.next().await {
                // Coalesce signal bursts (200 ms quiet window, capped at 600 ms
                // so dense BLE advertising during a scan still flushes updates).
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
                let next = read_known(&conn).await;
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
    WatchStream { rx, task }
}

// ---------------------------------------------------------------------------
// Adapter & device actions over BlueZ D-Bus

async fn default_adapter(conn: &zbus::Connection) -> Result<String, String> {
    let objects = managed_objects(conn).await.ok_or_else(|| "BlueZ unavailable".to_string())?;
    let mut adapters: Vec<String> = objects
        .into_iter()
        .filter_map(|(path, ifaces)| iface(&ifaces, ADAPTER_IFACE).is_some().then(|| path.as_str().to_string()))
        .collect();
    adapters.sort();
    adapters.into_iter().next().ok_or_else(|| "No Bluetooth adapter found".to_string())
}

struct DeviceMatch {
    path: String,
    adapter: String,
    icon: String,
}

async fn find_device(conn: &zbus::Connection, mac: &str) -> Result<(DeviceMatch, Vec<(String, String, bool, String)>), String> {
    let objects = managed_objects(conn).await.ok_or_else(|| "BlueZ unavailable".to_string())?;
    let mut found: Option<DeviceMatch> = None;
    let mut all = Vec::new();
    let mut fallback_adapter = String::new();
    for (path, ifaces) in objects {
        if iface(&ifaces, ADAPTER_IFACE).is_some() && fallback_adapter.is_empty() {
            fallback_adapter = path.as_str().to_string();
        }
        let Some(d) = iface(&ifaces, DEVICE_IFACE) else { continue };
        let addr = dbus::s(d, "Address");
        let icon = dbus::s(d, "Icon");
        let connected = dbus::b(d, "Connected");
        if addr.eq_ignore_ascii_case(mac) {
            let adapter = dbus::path(d, "Adapter");
            found = Some(DeviceMatch { path: path.as_str().to_string(), adapter, icon: icon.clone() });
        }
        all.push((path.as_str().to_string(), addr, connected, icon));
    }
    let mut target = found.ok_or_else(|| format!("Device {mac} not found"))?;
    if target.adapter.is_empty() {
        target.adapter = fallback_adapter;
    }
    Ok((target, all))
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

/// Powers the Bluetooth adapter on or off. Turning on clears any rfkill soft
/// block first and retries up to ~3 s while the controller finishes coming up
/// (Bluetooth.qml `_powerOnScript`).
pub async fn set_powered(on: bool) {
    if !on {
        cancel_discovery();
        let Ok(conn) = zbus::Connection::system().await else { return };
        let Ok(adapter) = default_adapter(&conn).await else { return };
        if let Err(err) = set_property(&conn, &adapter, ADAPTER_IFACE, "Powered", Value::from(false)).await {
            log::warn!("bluetooth power off: {err}");
        }
        return;
    }

    // Clear an rfkill soft block before asking BlueZ to power up.
    let _ = Command::new("rfkill")
        .args(["unblock", "bluetooth"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;

    let Ok(conn) = zbus::Connection::system().await else { return };
    for _ in 0..10 {
        if let Ok(adapter) = default_adapter(&conn).await {
            let props = dbus::props(&conn, BLUEZ, &adapter, ADAPTER_IFACE).await;
            if dbus::b(&props, "Powered") {
                return;
            }
            if set_property(&conn, &adapter, ADAPTER_IFACE, "Powered", Value::from(true)).await.is_ok() {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    log::warn!("bluetooth power on: timed out waiting for adapter");
}

// BlueZ scopes Adapter1.StartDiscovery to the caller's D-Bus connection:
// keeping a dedicated connection alive in a background task holds discovery
// open until stop_discovery / cancel_discovery or the 120 s timeout fires.
struct DiscoveryControl {
    stop: oneshot::Sender<Option<oneshot::Sender<()>>>,
}

static DISCOVERY: OnceLock<Mutex<Option<DiscoveryControl>>> = OnceLock::new();
static DISCOVERY_GEN: AtomicU64 = AtomicU64::new(0);

fn discovery_slot() -> &'static Mutex<Option<DiscoveryControl>> {
    DISCOVERY.get_or_init(|| Mutex::new(None))
}

/// Starts BlueZ discovery on the default adapter, bounded at 120 s.
pub async fn start_discovery() -> Result<(), String> {
    cancel_discovery();
    let epoch = DISCOVERY_GEN.fetch_add(1, Ordering::SeqCst) + 1;

    let conn = zbus::Connection::system().await.map_err(|e| e.to_string())?;
    let adapter = default_adapter(&conn).await?;
    conn.call_method(Some(BLUEZ), adapter.as_str(), Some(ADAPTER_IFACE), "StartDiscovery", &())
        .await
        .map_err(|e| e.to_string())?;

    // Cancelled while StartDiscovery was in flight: stop right away.
    if DISCOVERY_GEN.load(Ordering::SeqCst) != epoch {
        let _ = conn.call_method(Some(BLUEZ), adapter.as_str(), Some(ADAPTER_IFACE), "StopDiscovery", &()).await;
        return Ok(());
    }

    let (stop_tx, stop_rx) = oneshot::channel::<Option<oneshot::Sender<()>>>();
    {
        let mut slot = discovery_slot().lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(DiscoveryControl { stop: stop_tx });
    }

    tokio::spawn(async move {
        let done = match tokio::time::timeout(DISCOVERY_TIMEOUT, stop_rx).await {
            Ok(Ok(done)) => done,
            Ok(Err(_)) | Err(_) => None,
        };
        let _ = conn.call_method(Some(BLUEZ), adapter.as_str(), Some(ADAPTER_IFACE), "StopDiscovery", &()).await;
        // Clear our slot if no newer session has replaced it.
        if DISCOVERY_GEN.load(Ordering::SeqCst) == epoch {
            let mut slot = discovery_slot().lock().unwrap_or_else(|e| e.into_inner());
            let _ = slot.take();
        }
        if let Some(tx) = done {
            let _ = tx.send(());
        }
        drop(conn);
    });

    Ok(())
}

/// Stops any active discovery session synchronously (safe from UI `on_close`
/// where no Tokio runtime handle is guaranteed).
pub fn cancel_discovery() {
    DISCOVERY_GEN.fetch_add(1, Ordering::SeqCst);
    let prev = {
        let mut slot = discovery_slot().lock().unwrap_or_else(|e| e.into_inner());
        slot.take()
    };
    if let Some(ctrl) = prev {
        let _ = ctrl.stop.send(None);
    }
}

/// Stops any active discovery session and waits for BlueZ `StopDiscovery`.
pub async fn stop_discovery() {
    DISCOVERY_GEN.fetch_add(1, Ordering::SeqCst);
    let prev = {
        let mut slot = discovery_slot().lock().unwrap_or_else(|e| e.into_inner());
        slot.take()
    };
    if let Some(ctrl) = prev {
        let (done_tx, done_rx) = oneshot::channel();
        if ctrl.stop.send(Some(done_tx)).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(2), done_rx).await;
        }
    }
}

/// Connects to `mac`. If the target is an audio device and another audio device
/// is already connected, disconnects the previous one first in the same action
/// (STEAL). If the new connection fails, best-effort reconnects the previous
/// audio device silently (Bluetooth.qml `connectDevice` / `_rescueReconnect`).
pub async fn connect(mac: &str) -> Result<(), String> {
    let conn = zbus::Connection::system().await.map_err(|e| e.to_string())?;
    let (target, all) = find_device(&conn, mac).await?;

    // Non-audio devices (mice, keyboards) never steal.
    let steal_prev = if is_audio_icon(&target.icon) {
        all.into_iter()
            .find(|(_, addr, connected, icon)| *connected && !addr.eq_ignore_ascii_case(mac) && is_audio_icon(icon))
            .map(|(path, _, _, _)| path)
    } else {
        None
    };

    let mut disconnected_prev = false;
    let res = tokio::time::timeout(ACTION_TIMEOUT, async {
        if let Some(ref prev) = steal_prev {
            conn.call_method(Some(BLUEZ), prev.as_str(), Some(DEVICE_IFACE), "Disconnect", &())
                .await
                .map_err(|e| e.to_string())?;
            disconnected_prev = true;
        }
        conn.call_method(Some(BLUEZ), target.path.as_str(), Some(DEVICE_IFACE), "Connect", &())
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await;

    let result = match res {
        Ok(r) => r,
        Err(_) => Err("Timed out".to_string()),
    };

    if result.is_err()
        && disconnected_prev
        && let Some(prev) = steal_prev
    {
        // Best-effort silent rescue reconnect so the user isn't left without audio.
        tokio::spawn(async move {
            let Ok(conn) = zbus::Connection::system().await else { return };
            match tokio::time::timeout(
                ACTION_TIMEOUT,
                conn.call_method(Some(BLUEZ), prev.as_str(), Some(DEVICE_IFACE), "Connect", &()),
            )
            .await
            {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => log::warn!("bluetooth: rescue reconnect failed: {err}"),
                Err(_) => log::warn!("bluetooth: rescue reconnect timed out"),
            }
        });
    }

    result
}

/// Disconnects `mac` via `org.bluez.Device1.Disconnect`.
pub async fn disconnect(mac: &str) -> Result<(), String> {
    let conn = zbus::Connection::system().await.map_err(|e| e.to_string())?;
    let (target, _) = find_device(&conn, mac).await?;
    match tokio::time::timeout(
        ACTION_TIMEOUT,
        conn.call_method(Some(BLUEZ), target.path.as_str(), Some(DEVICE_IFACE), "Disconnect", &()),
    )
    .await
    {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("Timed out".to_string()),
    }
}

/// Removes (forgets) `mac` via `org.bluez.Adapter1.RemoveDevice`.
pub async fn forget(mac: &str) -> Result<(), String> {
    let conn = zbus::Connection::system().await.map_err(|e| e.to_string())?;
    let (target, _) = find_device(&conn, mac).await?;
    let adapter = if target.adapter.is_empty() { default_adapter(&conn).await? } else { target.adapter };
    let dev_obj = ObjectPath::try_from(target.path.as_str()).map_err(|e| e.to_string())?;
    match tokio::time::timeout(
        ACTION_TIMEOUT,
        conn.call_method(Some(BLUEZ), adapter.as_str(), Some(ADAPTER_IFACE), "RemoveDevice", &(dev_obj,)),
    )
    .await
    {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("Timed out".to_string()),
    }
}

// ---------------------------------------------------------------------------
// Built-in org.bluez.Agent1 for reliable pairing

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
#[allow(dead_code)]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

struct LumeBtAgent;

#[zbus::interface(name = "org.bluez.Agent1")]
impl LumeBtAgent {
    #[zbus(name = "Release")]
    async fn release(&self) {
        log::debug!("bluetooth agent: released by BlueZ");
    }

    #[zbus(name = "RequestPinCode")]
    async fn request_pin_code(&self, device: ObjectPath<'_>) -> Result<String, AgentError> {
        log::info!("bluetooth agent: RequestPinCode for {}", device.as_str());
        Ok("0000".to_string())
    }

    #[zbus(name = "DisplayPinCode")]
    async fn display_pin_code(&self, device: ObjectPath<'_>, pincode: String) {
        log::info!("bluetooth agent: DisplayPinCode for {} -> {pincode}", device.as_str());
    }

    #[zbus(name = "RequestPasskey")]
    async fn request_passkey(&self, device: ObjectPath<'_>) -> Result<u32, AgentError> {
        log::info!("bluetooth agent: RequestPasskey for {}", device.as_str());
        Ok(0)
    }

    #[zbus(name = "DisplayPasskey")]
    async fn display_passkey(&self, device: ObjectPath<'_>, passkey: u32, entered: u16) {
        log::info!(
            "bluetooth agent: DisplayPasskey for {} -> {:06} (entered {entered})",
            device.as_str(),
            passkey
        );
    }

    #[zbus(name = "RequestConfirmation")]
    async fn request_confirmation(&self, device: ObjectPath<'_>, passkey: u32) -> Result<(), AgentError> {
        log::info!(
            "bluetooth agent: accepting SSP RequestConfirmation for {} ({:06})",
            device.as_str(),
            passkey
        );
        Ok(())
    }

    #[zbus(name = "RequestAuthorization")]
    async fn request_authorization(&self, device: ObjectPath<'_>) -> Result<(), AgentError> {
        log::info!("bluetooth agent: accepting RequestAuthorization for {}", device.as_str());
        Ok(())
    }

    #[zbus(name = "AuthorizeService")]
    async fn authorize_service(&self, device: ObjectPath<'_>, uuid: String) -> Result<(), AgentError> {
        log::debug!("bluetooth agent: authorizing service {uuid} on {}", device.as_str());
        Ok(())
    }

    #[zbus(name = "Cancel")]
    async fn cancel(&self) {
        log::debug!("bluetooth agent: pairing canceled");
    }
}

fn is_already_exists_error(err: &zbus::Error) -> bool {
    match err {
        zbus::Error::MethodError(name, _, _) => {
            let s = name.as_str();
            s == "org.bluez.Error.AlreadyExists" || s.ends_with(".AlreadyExists")
        }
        other => other.to_string().contains("AlreadyExists"),
    }
}

/// Exports [`LumeBtAgent`] at [`AGENT_PATH`] on `conn` and registers it with
/// `org.bluez.AgentManager1` (best-effort, ignoring `AlreadyExists`).
/// Returns `true` when this call registered the agent on `conn`.
async fn ensure_agent_registered(conn: &zbus::Connection) -> bool {
    if let Err(err) = conn.object_server().at(AGENT_PATH, LumeBtAgent).await {
        log::warn!("bluetooth: failed to serve {AGENT_PATH}: {err}");
        return false;
    }
    let agent_path = ObjectPath::from_static_str_unchecked(AGENT_PATH);
    let registered = match conn
        .call_method(
            Some(BLUEZ),
            BLUEZ_ROOT,
            Some(AGENT_MGR_IFACE),
            "RegisterAgent",
            &(agent_path.clone(), AGENT_CAPABILITY),
        )
        .await
    {
        Ok(_) => true,
        Err(err) if is_already_exists_error(&err) => false,
        Err(err) => {
            log::warn!("bluetooth: RegisterAgent failed: {err}");
            return false;
        }
    };
    if let Err(err) = conn
        .call_method(
            Some(BLUEZ),
            BLUEZ_ROOT,
            Some(AGENT_MGR_IFACE),
            "RequestDefaultAgent",
            &(agent_path,),
        )
        .await
        && !is_already_exists_error(&err)
    {
        log::debug!("bluetooth: RequestDefaultAgent skipped: {err}");
    }
    registered
}

/// Pairs and trusts `mac` via `org.bluez.Device1.Pair` + `Trusted = true`,
/// ensuring [`LumeBtAgent`] is registered with BlueZ first.
pub async fn pair(mac: &str) -> Result<(), String> {
    let conn = zbus::Connection::system().await.map_err(|e| e.to_string())?;
    let registered_here = ensure_agent_registered(&conn).await;
    let (target, _) = find_device(&conn, mac).await?;
    // No 30 s watchdog here: pairing waits for user interaction on the device or agent.
    let res: Result<(), String> = async {
        conn.call_method(Some(BLUEZ), target.path.as_str(), Some(DEVICE_IFACE), "Pair", &())
            .await
            .map_err(|e| e.to_string())?;
        set_property(&conn, &target.path, DEVICE_IFACE, "Trusted", Value::from(true)).await?;
        Ok(())
    }
    .await;
    if registered_here {
        let agent_path = ObjectPath::from_static_str_unchecked(AGENT_PATH);
        let _ = conn
            .call_method(
                Some(BLUEZ),
                BLUEZ_ROOT,
                Some(AGENT_MGR_IFACE),
                "UnregisterAgent",
                &(agent_path,),
            )
            .await;
    }
    res
}

/// Cancels an in-flight pairing on `mac` (best effort, when the user clicks a busy row).
pub async fn cancel_pairing(mac: &str) {
    let Ok(conn) = zbus::Connection::system().await else { return };
    let Ok((target, _)) = find_device(&conn, mac).await else { return };
    let _ = conn.call_method(Some(BLUEZ), target.path.as_str(), Some(DEVICE_IFACE), "CancelPairing", &()).await;
}
