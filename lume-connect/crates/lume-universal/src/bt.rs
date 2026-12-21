//! Bluetooth Low Energy HID over GATT Profile (HOGP) peripheral on BlueZ.
//!
//! Exposes this computer as a composite Bluetooth keyboard + mouse directly
//! through BlueZ's `GattManager1` and `LEAdvertisingManager1` D-Bus APIs
//! (BlueZ 5.50+, verified on 5.88) without disabling BlueZ's `input` or `hog`
//! plugins, so existing Bluetooth peripherals and BR/EDR headsets keep working
//! on the same adapter.
//!
//! # Strict per-peer report isolation (zero broadcast)
//!
//! Reports are **only** ever delivered through per-peer `AF_UNIX`
//! `SOCK_SEQPACKET` sockets acquired via `GattCharacteristic1.AcquireNotify`.
//! We deliberately never emit D-Bus `PropertiesChanged("Value")` for HID
//! reports: in BlueZ 5.88 (`src/gatt-database.c`), `property_changed_cb()`
//! broadcasts to every device whose CCCD is enabled (including peers that were
//! rejected by `AcquireNotify` or bonded peers from an earlier run).
//!
//! # Bonded reconnect & daemon restart on BlueZ 5.88
//!
//! In BlueZ 5.88, `att_disconnect_cb()` shuts down a peer's `AcquireNotify`
//! socket on disconnect while keeping `ccc->value = 0x0001` persisted for
//! bonded devices. On reconnect within the same daemon run, `gatt_ccc_write_cb`
//! short-circuits `val == ccc->value` and does not call `AcquireNotify` again.
//! To restore isolated `AcquireNotify` sockets cleanly without ever falling
//! back to broadcast:
//! - On **daemon restart**, `RegisterApplication` allocates fresh GATT handles
//!   (CCCDs start at `0x0000` and BlueZ sends `Service Changed`), so bonded
//!   peers automatically re-discover `0x1812` and trigger `AcquireNotify`.
//! - On **bonded reconnect within the same daemon run**, if an allowed paired
//!   peer connects and does not re-acquire an `AcquireNotify` socket within
//!   [`REACQUIRE_GRACE`], `HogpServer` re-registers the GATT application
//!   (`UnregisterApplication` + `RegisterApplication`, rate-limited by
//!   [`REFRESH_COOLDOWN`]), prompting connected bonded centrals via
//!   `Service Changed` to re-subscribe and receive fresh isolated sockets.
//!
//! # GATT services exposed
//!
//! Only the HID Service (`0x1812`) is registered here. BlueZ 5.88 already
//! registers its own `Device Information Service (0x180A)` with `PnP ID` at
//! lower handles (`populate_devinfo_service`), so adding a second `0x180A`
//! would be ignored by centrals; and we do not publish a fake fixed-100%
//! `Battery Service (0x180F)`.
//!
//! # Security
//!
//! `Report Map (0x2A4B)`, both `Report (0x2A4D)` characteristics, `HID Control
//! Point (0x2A4C)` and `Protocol Mode (0x2A4E)` all require MITM-authenticated
//! encryption (`encrypt-authenticated-*`), preventing unauthenticated Just
//! Works links or nearby unbonded writes.

use std::collections::{HashMap, HashSet};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use zbus::zvariant::{ObjectPath, OwnedFd as ZOwnedFd, OwnedObjectPath, OwnedValue, Value};

use crate::hid::{
    KEYBOARD_DESCRIPTOR, KeyboardReport, MOUSE_DESCRIPTOR, MOUSE_PRODUCT_ID, MouseReport,
    VENDOR_ID,
};

const BLUEZ_SERVICE: &str = "org.bluez";
const ADAPTER_IFACE: &str = "org.bluez.Adapter1";
const DEVICE_IFACE: &str = "org.bluez.Device1";
const GATT_MANAGER_IFACE: &str = "org.bluez.GattManager1";
const LE_ADV_MANAGER_IFACE: &str = "org.bluez.LEAdvertisingManager1";
const AGENT_MANAGER_IFACE: &str = "org.bluez.AgentManager1";

const APP_ROOT: &str = "/org/lumeos/universal/gatt";
const HID_SVC_PATH: &str = "/org/lumeos/universal/gatt/hid";
const HID_INFO_PATH: &str = "/org/lumeos/universal/gatt/hid/info";
const HID_MAP_PATH: &str = "/org/lumeos/universal/gatt/hid/map";
const HID_CTRL_PATH: &str = "/org/lumeos/universal/gatt/hid/ctrl";
const HID_PROTO_PATH: &str = "/org/lumeos/universal/gatt/hid/proto";
const HID_MOUSE_PATH: &str = "/org/lumeos/universal/gatt/hid/mouse";
const HID_MOUSE_REF_PATH: &str = "/org/lumeos/universal/gatt/hid/mouse/ref";
const HID_KBD_PATH: &str = "/org/lumeos/universal/gatt/hid/kbd";
const HID_KBD_REF_PATH: &str = "/org/lumeos/universal/gatt/hid/kbd/ref";

const ADV_PREFIX: &str = "/org/lumeos/universal/adv";
const AGENT_PATH: &str = "/org/lumeos/universal/agent";

const UUID_HID_SERVICE: &str = "00001812-0000-1000-8000-00805f9b34fb";
const UUID_HID_INFO: &str = "00002a4a-0000-1000-8000-00805f9b34fb";
const UUID_REPORT_MAP: &str = "00002a4b-0000-1000-8000-00805f9b34fb";
const UUID_HID_CONTROL_POINT: &str = "00002a4c-0000-1000-8000-00805f9b34fb";
const UUID_REPORT: &str = "00002a4d-0000-1000-8000-00805f9b34fb";
const UUID_PROTOCOL_MODE: &str = "00002a4e-0000-1000-8000-00805f9b34fb";
const UUID_REPORT_REFERENCE: &str = "00002908-0000-1000-8000-00805f9b34fb";

/// Report IDs inside the composite HOGP Report Map. In HOGP notifications the
/// ID is implied by the characteristic's Report Reference descriptor (0x2908),
/// so payloads stay identical to `MouseReport::bytes()` (7 B) and
/// `KeyboardReport::bytes()` (8 B).
pub const MOUSE_REPORT_ID: u8 = 1;
pub const KEYBOARD_REPORT_ID: u8 = 2;

/// Minimum recommended mouse report coalescing gap over BLE (125 Hz), matching
/// Android's typical 7.5–11.25 ms HOGP connection interval so reports do not
/// bunch into the same connection event and skew Android's velocity tracker.
pub const BLE_MIN_REPORT_GAP: Duration = Duration::from_millis(8);

/// Generic HID appearance (Bluetooth SIG Assigned Numbers §2.6.3).
pub const APPEARANCE_GENERIC_HID: u16 = 0x03C0;

/// Default timeout (seconds) for discoverable pairing advertisements so the
/// adapter never remains discoverable indefinitely.
pub const DEFAULT_DISCOVERABLE_TIMEOUT_SECS: u16 = 120;

/// HID Information (0x2A4A): bcdHID = 1.11 (0x0111 LE), country = 0,
/// flags = RemoteWake (0x01) | NormallyConnectable (0x02).
pub const HID_INFO_BYTES: [u8; 4] = [0x11, 0x01, 0x00, 0x03];

/// Maximum simultaneous peer notification sockets per characteristic.
pub const MAX_PEERS: usize = 8;

/// Bluetooth Core Specification version code for 4.2 (LE Secure Connections).
pub const BT_VERSION_4_2: u8 = 8;
/// Bluetooth Core Specification version code for 4.1 (dual-role topology).
pub const BT_VERSION_4_1: u8 = 7;

/// How long to wait after a bonded peer connects before assuming BlueZ 5.88
/// short-circuited its cached CCCD and refreshing the GATT application.
const REACQUIRE_GRACE: Duration = Duration::from_millis(400);

/// Minimum interval between GATT application refreshes to avoid refresh loops.
const REFRESH_COOLDOWN: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReportKind {
    Mouse,
    Keyboard,
}

/// Inserts a `Report ID (id)` item (`0x85, id`) immediately after the leading
/// `Collection (Application)` (`0xa1, 0x01`) of a single-collection HID report
/// descriptor so it can live inside a composite HOGP Report Map.
fn with_report_id(desc: &[u8], report_id: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(desc.len() + 2);
    let mut inserted = false;
    let mut i = 0;
    while i < desc.len() {
        let prefix = desc[i];
        let len = match prefix & 0x03 {
            3 => 4,
            n => n as usize,
        };
        let end = (i + 1 + len).min(desc.len());
        out.extend_from_slice(&desc[i..end]);
        if !inserted && end == i + 2 && desc[i] == 0xa1 && desc[i + 1] == 0x01 {
            out.push(0x85);
            out.push(report_id);
            inserted = true;
        }
        i = end;
    }
    debug_assert!(inserted, "descriptor missing top-level Application Collection");
    out
}

/// Composite HOGP Report Map built directly from `hid::MOUSE_DESCRIPTOR`
/// (Report ID 1) and `hid::KEYBOARD_DESCRIPTOR` (Report ID 2).
pub fn hogp_report_map() -> Vec<u8> {
    let mut map = with_report_id(MOUSE_DESCRIPTOR, MOUSE_REPORT_ID);
    map.extend_from_slice(&with_report_id(KEYBOARD_DESCRIPTOR, KEYBOARD_REPORT_ID));
    map
}

/// Reference PnP ID encoding (USB-IF source `0x02`, pid.codes VID `0x1209`,
/// Lume mouse PID `0x4c4d`, version `0x0100`). Not published as a duplicate
/// `0x180A` GATT service because BlueZ 5.88 already owns `0x180A`.
pub fn pnp_id_bytes() -> [u8; 7] {
    let vid = VENDOR_ID.to_le_bytes();
    let pid = MOUSE_PRODUCT_ID.to_le_bytes();
    let ver = 0x0100u16.to_le_bytes();
    [0x02, vid[0], vid[1], pid[0], pid[1], ver[0], ver[1]]
}

/// Validates and uppercases a Bluetooth MAC address (`AA:BB:CC:DD:EE:FF`).
pub fn normalize_mac(mac: &str) -> Option<String> {
    let s = mac.trim();
    if s.len() != 17 {
        return None;
    }
    let bytes = s.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if idx % 3 == 2 {
            if b != b':' {
                return None;
            }
        } else if !b.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(s.to_ascii_uppercase())
}

/// Extracts a canonical MAC address from a BlueZ device object path such as
/// `/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF`.
pub fn mac_from_device_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/org/bluez/")?;
    let (adapter, dev) = rest.split_once('/')?;
    if !adapter.starts_with("hci")
        || adapter.len() < 4
        || !adapter[3..].bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hex_mac = dev.strip_prefix("dev_")?;
    if hex_mac.contains('/') || hex_mac.len() != 17 {
        return None;
    }
    let bytes = hex_mac.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if idx % 3 == 2 {
            if b != b'_' {
                return None;
            }
        } else if !b.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(hex_mac.replace('_', ":").to_ascii_uppercase())
}

/// Capabilities of one local BlueZ adapter relevant to HOGP peripheral mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterCaps {
    pub path: String,
    pub address: String,
    pub version: u8,
    pub roles: Vec<String>,
    pub gatt_manager: bool,
    pub adv_supported_instances: u8,
    pub powered: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdapterSupport {
    /// Controller advertises Bluetooth >= 4.1 (dual-role topology in spec).
    pub dual_role_spec: bool,
    /// Controller advertises Bluetooth >= 4.2 (LE Secure Connections).
    pub secure_connections: bool,
    /// Controller advertises `"central-peripheral"` concurrent LE role.
    pub concurrent_dual_role: bool,
}

impl AdapterCaps {
    pub fn check_hogp(&self) -> Result<AdapterSupport, String> {
        if !self.gatt_manager {
            return Err(format!("{}: BlueZ GattManager1 interface missing", self.path));
        }
        if self.adv_supported_instances == 0 {
            return Err(format!(
                "{}: controller does not support LE advertising instances",
                self.path
            ));
        }
        if !self.roles.iter().any(|r| r == "peripheral") {
            return Err(format!(
                "{}: controller does not report the BLE peripheral role (roles={:?})",
                self.path, self.roles
            ));
        }
        Ok(AdapterSupport {
            dual_role_spec: self.version >= BT_VERSION_4_1,
            secure_connections: self.version >= BT_VERSION_4_2,
            concurrent_dual_role: self.roles.iter().any(|r| r == "central-peripheral"),
        })
    }
}

#[derive(Debug, Clone)]
pub struct HogpConfig {
    /// Adapter name (`"hci0"`) or full BlueZ path (`"/org/bluez/hci0"`).
    /// `None` selects the first capable adapter sorted by path.
    pub adapter: Option<String>,
    /// Name advertised over BLE (`LocalName`, kept short to fit in legacy AD).
    pub local_name: String,
    /// GAP Appearance value (default [`APPEARANCE_GENERIC_HID`]).
    pub appearance: u16,
    /// Whether the initial advertisement sets the general discoverable flag.
    pub discoverable: bool,
    /// Start advertising immediately on [`HogpServer::start`]. Defaults to
    /// `false` so callers advertise only when a configured device is absent or
    /// pairing mode is active.
    pub start_advertising: bool,
    /// Timeout in seconds for discoverable advertisements (`None` = no timeout;
    /// defaults to [`DEFAULT_DISCOVERABLE_TIMEOUT_SECS`]).
    pub discoverable_timeout_secs: Option<u16>,
    /// Optional set of canonical MAC addresses allowed to acquire report
    /// notifications. `None` allows any MITM-authenticated LE peer.
    pub allowed_macs: Option<HashSet<String>>,
    /// Override D-Bus system bus address (for isolated `btvirt` test benches).
    pub bus_address: Option<String>,
}

impl Default for HogpConfig {
    fn default() -> Self {
        Self {
            adapter: None,
            local_name: "Lume Universal".into(),
            appearance: APPEARANCE_GENERIC_HID,
            discoverable: false,
            start_advertising: false,
            discoverable_timeout_secs: Some(DEFAULT_DISCOVERABLE_TIMEOUT_SECS),
            allowed_macs: None,
            bus_address: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerEvent {
    /// A peer subscribed to a report characteristic and got an isolated socket.
    Subscribed {
        mac: String,
        device_path: String,
        kind: ReportKind,
        mtu: u16,
    },
    /// A peer has both mouse and keyboard `AcquireNotify` sockets ready.
    Ready {
        mac: String,
        device_path: String,
        mtu: u16,
    },
    /// A peer's notification channel closed or BlueZ reported disconnect.
    Disconnected { mac: String, device_path: String },
    /// Peer wrote to HID Control Point (0x2A4C): `true` = Suspend, `false` = Exit Suspend.
    Suspended { mac: String, suspended: bool },
    /// BlueZ released the active advertisement (for example when a peer
    /// connected or the advertisement timeout elapsed).
    AdvertisementReleased,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// No active `AcquireNotify` socket for that peer/report kind.
    NotReady,
    /// Kernel socket buffer full (`EAGAIN`/`EWOULDBLOCK`): caller may drop or retry.
    WouldBlock,
    /// Peer socket closed (`EPIPE`/`ECONNRESET`): peer entry has been cleared.
    Disconnected,
    /// Unexpected OS error writing to the `SOCK_SEQPACKET` fd.
    Io(String),
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendError::NotReady => write!(f, "peer notification socket not ready"),
            SendError::WouldBlock => write!(f, "peer notification socket full"),
            SendError::Disconnected => write!(f, "peer notification socket closed"),
            SendError::Io(e) => write!(f, "socket write error: {e}"),
        }
    }
}

impl std::error::Error for SendError {}

#[derive(Debug)]
pub enum BtError {
    Bus(String),
    Adapter(String),
    Bluez(String),
}

impl std::fmt::Display for BtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BtError::Bus(e) => write!(f, "D-Bus error: {e}"),
            BtError::Adapter(e) => write!(f, "Bluetooth adapter error: {e}"),
            BtError::Bluez(e) => write!(f, "BlueZ error: {e}"),
        }
    }
}

impl std::error::Error for BtError {}

/// Creates a non-blocking, close-on-exec `AF_UNIX` `SOCK_SEQPACKET` pair.
/// Element 0 stays in the daemon; element 1 is handed to BlueZ over D-Bus.
fn create_seqpacket_pair() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1i32; 2];
    let rc = unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
            fds.as_mut_ptr(),
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let a = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let b = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    Ok((a, b))
}

/// Non-blocking, SIGPIPE-safe write of one HID report packet.
fn send_seqpacket(fd: &OwnedFd, payload: &[u8]) -> Result<(), SendError> {
    let n = unsafe {
        libc::send(
            fd.as_raw_fd(),
            payload.as_ptr().cast(),
            payload.len(),
            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
        )
    };
    if n == payload.len() as isize {
        return Ok(());
    }
    if n >= 0 {
        return Err(SendError::Io(format!(
            "short SEQPACKET write: {n}/{}",
            payload.len()
        )));
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EAGAIN) => Err(SendError::WouldBlock),
        Some(libc::EPIPE | libc::ECONNRESET | libc::ENOTCONN | libc::ESHUTDOWN) => {
            Err(SendError::Disconnected)
        }
        _ => Err(SendError::Io(err.to_string())),
    }
}

/// Returns `true` if the peer end of the socket has hung up (non-blocking `POLLHUP`).
fn fd_hung_up(fd: &OwnedFd) -> bool {
    let mut pfd = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLOUT,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
    rc > 0 && (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
}

fn slice_with_offset(data: &[u8], offset: u16) -> zbus::fdo::Result<Vec<u8>> {
    let off = offset as usize;
    if off > data.len() {
        return Err(zbus::fdo::Error::Failed(format!(
            "invalid offset {off} for value of length {}",
            data.len()
        )));
    }
    Ok(data[off..].to_vec())
}

fn opt_u16(options: &HashMap<String, OwnedValue>, key: &str, default: u16) -> u16 {
    options
        .get(key)
        .and_then(|v| u16::try_from(v.try_clone().ok()?).ok())
        .unwrap_or(default)
}

fn opt_device_path(options: &HashMap<String, OwnedValue>) -> Option<String> {
    options.get("device").and_then(|v| {
        OwnedObjectPath::try_from(v.try_clone().ok()?)
            .ok()
            .map(|p| p.as_str().to_string())
            .or_else(|| String::try_from(v.try_clone().ok()?).ok())
    })
}

fn opt_str(options: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    options
        .get(key)
        .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
}

/// Snapshot of a connected HOGP peer's isolated socket state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerStatus {
    pub mac: String,
    pub device_path: String,
    pub mtu: u16,
    pub mouse_ready: bool,
    pub keyboard_ready: bool,
}

/// Per-peer notification sockets owned by the HOGP GATT server.
#[derive(Default)]
struct PeerChannel {
    device_path: String,
    mtu: u16,
    mouse: Option<OwnedFd>,
    keyboard: Option<OwnedFd>,
    ready_emitted: bool,
}

#[derive(Debug, Clone)]
struct BluezDeviceState {
    device_path: String,
    connected: bool,
    paired: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum DeviceTransition {
    None,
    Disconnected { mac: String, device_path: String },
    /// A paired, allowed device reconnected without live `AcquireNotify` fds;
    /// the server should check after [`REACQUIRE_GRACE`] whether a GATT app
    /// refresh (`Service Changed`) is needed to re-trigger `AcquireNotify`.
    NeedsReacquireCheck { mac: String },
}

struct PeerTable {
    peers: HashMap<String, PeerChannel>,
    allowed: Option<HashSet<String>>,
    devices: HashMap<String, BluezDeviceState>,
    last_refresh: Option<Instant>,
}

impl PeerTable {
    fn new(allowed: Option<HashSet<String>>) -> Self {
        Self {
            peers: HashMap::new(),
            allowed,
            devices: HashMap::new(),
            last_refresh: None,
        }
    }

    fn is_allowed(&self, mac: &str) -> bool {
        self.allowed.as_ref().is_none_or(|set| set.contains(mac))
    }

    fn has_live_sockets(&mut self, mac: &str) -> bool {
        self.reap_dead();
        self.peers
            .get(mac)
            .is_some_and(|ch| ch.mouse.is_some() && ch.keyboard.is_some())
    }

    /// Drops entries whose sockets already received `POLLHUP` so they do not
    /// count against [`MAX_PEERS`].
    fn reap_dead(&mut self) -> Vec<(String, String)> {
        let mut dead = Vec::new();
        self.peers.retain(|mac, ch| {
            if ch.mouse.as_ref().is_some_and(fd_hung_up) {
                ch.mouse = None;
            }
            if ch.keyboard.as_ref().is_some_and(fd_hung_up) {
                ch.keyboard = None;
            }
            let alive = ch.mouse.is_some() || ch.keyboard.is_some();
            if !alive {
                dead.push((mac.clone(), ch.device_path.clone()));
            }
            alive
        });
        dead
    }

    /// Installs a newly acquired socket for `(mac, kind)`. Returns `true` when
    /// this call completes the peer (both mouse and keyboard ready for the
    /// first time on this connection).
    fn insert(
        &mut self,
        mac: String,
        device_path: String,
        kind: ReportKind,
        mtu: u16,
        fd: OwnedFd,
    ) -> Result<bool, String> {
        self.reap_dead();
        if !self.is_allowed(&mac) {
            return Err(format!("peer {mac} is not in allowlist"));
        }
        if !self.peers.contains_key(&mac) && self.peers.len() >= MAX_PEERS {
            return Err(format!("peer limit ({MAX_PEERS}) reached"));
        }
        // BlueZ creates brand-new Device1 objects with Connected=true inside
        // InterfacesAdded (not PropertiesChanged), so record connected+paired
        // here so its very first disconnect emits Disconnected cleanly.
        self.devices.insert(
            mac.clone(),
            BluezDeviceState {
                device_path: device_path.clone(),
                connected: true,
                paired: true,
            },
        );
        let ch = self.peers.entry(mac).or_default();
        ch.device_path = device_path;
        ch.mtu = mtu;
        match kind {
            ReportKind::Mouse => ch.mouse = Some(fd),
            ReportKind::Keyboard => ch.keyboard = Some(fd),
        }
        let now_ready = ch.mouse.is_some() && ch.keyboard.is_some() && !ch.ready_emitted;
        if now_ready {
            ch.ready_emitted = true;
        }
        Ok(now_ready)
    }

    /// Updates BlueZ `Device1` state for a device on our adapter.
    fn update_device(
        &mut self,
        mac: String,
        device_path: String,
        connected: Option<bool>,
        paired: Option<bool>,
    ) -> DeviceTransition {
        let reaped_this = self.reap_dead().into_iter().any(|(m, _)| m == mac);
        let entry = self
            .devices
            .entry(mac.clone())
            .or_insert_with(|| BluezDeviceState {
                device_path: device_path.clone(),
                connected: false,
                paired: false,
            });
        entry.device_path = device_path.clone();
        let was_connected = entry.connected;
        if let Some(c) = connected {
            entry.connected = c;
        }
        if let Some(p) = paired {
            entry.paired = p;
        }
        let now_connected = entry.connected;
        let is_paired = entry.paired;

        if was_connected && !now_connected {
            let removed = self.peers.remove(&mac).is_some();
            if reaped_this || removed {
                return DeviceTransition::Disconnected { mac, device_path };
            }
        } else if !was_connected
            && now_connected
            && is_paired
            && self.is_allowed(&mac)
            && !self.peers.contains_key(&mac)
        {
            return DeviceTransition::NeedsReacquireCheck { mac };
        }
        DeviceTransition::None
    }

    /// True if `mac` is still connected, paired, allowed, lacks live sockets,
    /// and the refresh cooldown has elapsed.
    fn should_refresh_for(&mut self, mac: &str, now: Instant) -> bool {
        if self.has_live_sockets(mac) || !self.is_allowed(mac) {
            return false;
        }
        let still_connected_paired = self
            .devices
            .get(mac)
            .is_some_and(|d| d.connected && d.paired);
        if !still_connected_paired {
            return false;
        }
        if self
            .last_refresh
            .is_some_and(|t| now.saturating_duration_since(t) < REFRESH_COOLDOWN)
        {
            return false;
        }
        self.last_refresh = Some(now);
        true
    }

    fn remove_peer(&mut self, mac: &str) -> Option<String> {
        self.peers.remove(mac).map(|ch| ch.device_path)
    }

    fn peer_statuses(&mut self) -> Vec<PeerStatus> {
        self.reap_dead();
        let mut out: Vec<PeerStatus> = self
            .peers
            .iter()
            .map(|(mac, ch)| PeerStatus {
                mac: mac.clone(),
                device_path: ch.device_path.clone(),
                mtu: ch.mtu,
                mouse_ready: ch.mouse.is_some(),
                keyboard_ready: ch.keyboard.is_some(),
            })
            .collect();
        out.sort_by(|a, b| a.mac.cmp(&b.mac));
        out
    }

    /// Delivers `payload` exclusively through `mac`'s isolated `AcquireNotify`
    /// `SOCK_SEQPACKET` fd. Never broadcasts.
    fn send_socket(&mut self, mac: &str, kind: ReportKind, payload: &[u8]) -> Result<(), SendError> {
        self.reap_dead();
        let Some(ch) = self.peers.get_mut(mac) else {
            return Err(SendError::NotReady);
        };
        let slot = match kind {
            ReportKind::Mouse => &mut ch.mouse,
            ReportKind::Keyboard => &mut ch.keyboard,
        };
        let Some(fd) = slot.as_ref() else {
            return Err(SendError::NotReady);
        };
        let res = send_seqpacket(fd, payload);
        if matches!(res, Err(SendError::Disconnected)) {
            *slot = None;
            if ch.mouse.is_none() && ch.keyboard.is_none() {
                self.peers.remove(mac);
            } else {
                ch.ready_emitted = false;
            }
        }
        res
    }
}

struct SharedState {
    peers: Mutex<PeerTable>,
    events: mpsc::UnboundedSender<PeerEvent>,
}

// --- D-Bus GATT Server Objects ---

struct GattService {
    uuid: String,
}

#[zbus::interface(name = "org.bluez.GattService1")]
impl GattService {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        &self.uuid
    }

    #[zbus(property, name = "Primary")]
    fn primary(&self) -> bool {
        true
    }
}

struct StaticCharacteristic {
    uuid: String,
    service: OwnedObjectPath,
    flags: Vec<String>,
    value: Mutex<Vec<u8>>,
    writable_kind: Option<StaticWriteKind>,
    shared: Arc<SharedState>,
}

#[derive(Clone, Copy)]
enum StaticWriteKind {
    ProtocolMode,
    ControlPoint,
}

#[zbus::interface(name = "org.bluez.GattCharacteristic1")]
impl StaticCharacteristic {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        &self.uuid
    }

    #[zbus(property, name = "Service")]
    fn service(&self) -> OwnedObjectPath {
        self.service.clone()
    }

    #[zbus(property, name = "Flags")]
    fn flags(&self) -> Vec<String> {
        self.flags.clone()
    }

    #[zbus(name = "ReadValue")]
    fn read_value(&self, options: HashMap<String, OwnedValue>) -> zbus::fdo::Result<Vec<u8>> {
        let offset = opt_u16(&options, "offset", 0);
        let guard = self.value.lock().unwrap();
        slice_with_offset(&guard, offset)
    }

    #[zbus(name = "WriteValue")]
    fn write_value(
        &self,
        value: Vec<u8>,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<()> {
        let Some(kind) = self.writable_kind else {
            return Err(zbus::fdo::Error::NotSupported(
                "characteristic is read-only".into(),
            ));
        };
        if value.len() != 1 {
            return Err(zbus::fdo::Error::InvalidArgs(
                "expected 1-byte HID control/protocol value".into(),
            ));
        }
        match kind {
            StaticWriteKind::ProtocolMode => {
                // Boot Protocol (0) is intentionally unsupported because Boot
                // Input/Output characteristics (0x2A22/0x2A32/0x2A33) are not
                // exposed; HOGP hosts use Report Protocol (1).
                if value[0] != 1 {
                    return Err(zbus::fdo::Error::NotSupported(
                        "only Report Protocol Mode (1) is supported".into(),
                    ));
                }
                *self.value.lock().unwrap() = value;
            }
            StaticWriteKind::ControlPoint => {
                if value[0] > 1 {
                    return Err(zbus::fdo::Error::InvalidArgs(
                        "control point must be 0 (suspend) or 1 (exit suspend)".into(),
                    ));
                }
                let suspended = value[0] == 0;
                if let Some(mac) = opt_device_path(&options).as_deref().and_then(mac_from_device_path)
                    && self.shared.peers.lock().unwrap().is_allowed(&mac)
                {
                    let _ = self
                        .shared
                        .events
                        .send(PeerEvent::Suspended { mac, suspended });
                }
            }
        }
        Ok(())
    }
}

struct ReportCharacteristic {
    kind: ReportKind,
    uuid: String,
    service: OwnedObjectPath,
    flags: Vec<String>,
    zero_report: Vec<u8>,
    shared: Arc<SharedState>,
}

#[zbus::interface(name = "org.bluez.GattCharacteristic1")]
impl ReportCharacteristic {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        &self.uuid
    }

    #[zbus(property, name = "Service")]
    fn service(&self) -> OwnedObjectPath {
        self.service.clone()
    }

    #[zbus(property, name = "Flags")]
    fn flags(&self) -> Vec<String> {
        self.flags.clone()
    }

    /// Presence of `NotifyAcquired` tells BlueZ this server supports
    /// `AcquireNotify` (see `org.bluez.GattCharacteristic(5)`).
    #[zbus(property, name = "NotifyAcquired")]
    fn notify_acquired(&self) -> bool {
        false
    }

    #[zbus(name = "ReadValue")]
    fn read_value(&self, options: HashMap<String, OwnedValue>) -> zbus::fdo::Result<Vec<u8>> {
        let offset = opt_u16(&options, "offset", 0);
        slice_with_offset(&self.zero_report, offset)
    }

    #[zbus(name = "AcquireNotify")]
    fn acquire_notify(
        &self,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<(ZOwnedFd, u16)> {
        let device_path = opt_device_path(&options)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs("missing device option".into()))?;
        let mac = mac_from_device_path(&device_path).ok_or_else(|| {
            zbus::fdo::Error::InvalidArgs(format!("invalid BlueZ device path: {device_path}"))
        })?;
        let mtu = opt_u16(&options, "mtu", 23).clamp(23, 512);
        let link = opt_str(&options, "link").unwrap_or_else(|| "LE".into());
        if link != "LE" {
            warn!(%mac, %link, "rejecting non-LE HOGP notification subscription");
            return Err(zbus::fdo::Error::NotSupported(format!(
                "HOGP requires LE transport, got {link}"
            )));
        }
        let (app_fd, bluez_fd) = create_seqpacket_pair()
            .map_err(|e| zbus::fdo::Error::Failed(format!("socketpair failed: {e}")))?;

        let (became_ready, reaped) = {
            let mut table = self.shared.peers.lock().unwrap();
            let reaped = table.reap_dead();
            let ready = table
                .insert(mac.clone(), device_path.clone(), self.kind, mtu, app_fd)
                .map_err(zbus::fdo::Error::AccessDenied)?;
            (ready, reaped)
        };
        for (dead_mac, dead_path) in reaped {
            let _ = self.shared.events.send(PeerEvent::Disconnected {
                mac: dead_mac,
                device_path: dead_path,
            });
        }
        info!(
            %mac,
            kind = ?self.kind,
            mtu,
            %link,
            "BLE HOGP peer acquired notification socket"
        );
        let _ = self.shared.events.send(PeerEvent::Subscribed {
            mac: mac.clone(),
            device_path: device_path.clone(),
            kind: self.kind,
            mtu,
        });
        if became_ready {
            let _ = self.shared.events.send(PeerEvent::Ready {
                mac,
                device_path,
                mtu,
            });
        }
        Ok((ZOwnedFd::from(bluez_fd), mtu))
    }

    #[zbus(name = "StartNotify")]
    fn start_notify(&self) -> zbus::fdo::Result<()> {
        // Never use the StartNotify/PropertiesChanged broadcast path.
        warn!(kind = ?self.kind, "rejecting StartNotify; AcquireNotify is mandatory");
        Err(zbus::fdo::Error::AccessDenied(
            "AcquireNotify is required for HOGP reports".into(),
        ))
    }

    #[zbus(name = "StopNotify")]
    fn stop_notify(&self) -> zbus::fdo::Result<()> {
        debug!(kind = ?self.kind, "StopNotify called");
        Ok(())
    }
}

struct GattDescriptor {
    uuid: String,
    characteristic: OwnedObjectPath,
    flags: Vec<String>,
    value: Vec<u8>,
}

#[zbus::interface(name = "org.bluez.GattDescriptor1")]
impl GattDescriptor {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        &self.uuid
    }

    #[zbus(property, name = "Characteristic")]
    fn characteristic(&self) -> OwnedObjectPath {
        self.characteristic.clone()
    }

    #[zbus(property, name = "Flags")]
    fn flags(&self) -> Vec<String> {
        self.flags.clone()
    }

    #[zbus(name = "ReadValue")]
    fn read_value(&self, options: HashMap<String, OwnedValue>) -> zbus::fdo::Result<Vec<u8>> {
        let offset = opt_u16(&options, "offset", 0);
        slice_with_offset(&self.value, offset)
    }
}

struct LeAdvertisement {
    local_name: String,
    appearance: u16,
    discoverable: bool,
    timeout: u16,
    events: mpsc::UnboundedSender<PeerEvent>,
}

#[zbus::interface(name = "org.bluez.LEAdvertisement1")]
impl LeAdvertisement {
    #[zbus(name = "Release")]
    fn release(&self) {
        info!("BlueZ released LE advertisement");
        let _ = self.events.send(PeerEvent::AdvertisementReleased);
    }

    #[zbus(property, name = "Type")]
    fn adv_type(&self) -> &str {
        "peripheral"
    }

    #[zbus(property, name = "ServiceUUIDs")]
    fn service_uuids(&self) -> Vec<String> {
        vec!["1812".into()]
    }

    #[zbus(property, name = "LocalName")]
    fn local_name(&self) -> &str {
        &self.local_name
    }

    #[zbus(property, name = "Appearance")]
    fn appearance(&self) -> u16 {
        self.appearance
    }

    #[zbus(property, name = "Discoverable")]
    fn discoverable(&self) -> bool {
        self.discoverable
    }

    /// Advertisement timeout in seconds (0 = no timeout, used only when
    /// explicitly requested for non-discoverable bonded reconnects).
    #[zbus(property, name = "Timeout")]
    fn timeout(&self) -> u16 {
        self.timeout
    }
}

// --- Optional DisplayYesNo Pairing Agent (Numeric Comparison / Passkey, never Just Works) ---

#[derive(Debug, Clone)]
pub enum PairingRequest {
    ConfirmPasskey { mac: String, passkey: u32 },
    DisplayPasskey { mac: String, passkey: u32, entered: u16 },
    DisplayPinCode { mac: String, pincode: String },
    RequestPasskey { mac: String },
    AuthorizeService { mac: String, uuid: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingResponse {
    Accept,
    Reject,
    Passkey(u32),
}

pub type PairingCallback = Arc<dyn Fn(PairingRequest) -> PairingResponse + Send + Sync>;

struct BluezPairingAgent {
    callback: PairingCallback,
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl BluezPairingAgent {
    #[zbus(name = "Release")]
    fn release(&self) {
        debug!("BlueZ released pairing agent");
    }

    #[zbus(name = "RequestConfirmation")]
    fn request_confirmation(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
    ) -> zbus::fdo::Result<()> {
        let mac = mac_from_device_path(device.as_str()).ok_or_else(|| {
            zbus::fdo::Error::InvalidArgs(format!("invalid device path: {}", device.as_str()))
        })?;
        match (self.callback)(PairingRequest::ConfirmPasskey {
            mac: mac.clone(),
            passkey,
        }) {
            PairingResponse::Accept => {
                info!(%mac, passkey, "Numeric Comparison confirmed");
                Ok(())
            }
            _ => {
                warn!(%mac, passkey, "Numeric Comparison rejected");
                Err(zbus::fdo::Error::AccessDenied("pairing rejected".into()))
            }
        }
    }

    #[zbus(name = "DisplayPasskey")]
    fn display_passkey(&self, device: ObjectPath<'_>, passkey: u32, entered: u16) {
        if let Some(mac) = mac_from_device_path(device.as_str()) {
            let _ = (self.callback)(PairingRequest::DisplayPasskey {
                mac,
                passkey,
                entered,
            });
        }
    }

    #[zbus(name = "DisplayPinCode")]
    fn display_pin_code(&self, device: ObjectPath<'_>, pincode: String) {
        if let Some(mac) = mac_from_device_path(device.as_str()) {
            let _ = (self.callback)(PairingRequest::DisplayPinCode { mac, pincode });
        }
    }

    #[zbus(name = "RequestPasskey")]
    fn request_passkey(&self, device: ObjectPath<'_>) -> zbus::fdo::Result<u32> {
        let mac = mac_from_device_path(device.as_str()).ok_or_else(|| {
            zbus::fdo::Error::InvalidArgs(format!("invalid device path: {}", device.as_str()))
        })?;
        match (self.callback)(PairingRequest::RequestPasskey { mac: mac.clone() }) {
            PairingResponse::Passkey(code) if code <= 999_999 => Ok(code),
            _ => {
                warn!(%mac, "passkey entry rejected");
                Err(zbus::fdo::Error::AccessDenied("passkey rejected".into()))
            }
        }
    }

    #[zbus(name = "AuthorizeService")]
    fn authorize_service(
        &self,
        device: ObjectPath<'_>,
        uuid: String,
    ) -> zbus::fdo::Result<()> {
        let mac = mac_from_device_path(device.as_str()).ok_or_else(|| {
            zbus::fdo::Error::InvalidArgs(format!("invalid device path: {}", device.as_str()))
        })?;
        match (self.callback)(PairingRequest::AuthorizeService {
            mac: mac.clone(),
            uuid: uuid.clone(),
        }) {
            PairingResponse::Accept => Ok(()),
            _ => {
                warn!(%mac, %uuid, "service authorization rejected");
                Err(zbus::fdo::Error::AccessDenied("service rejected".into()))
            }
        }
    }

    #[zbus(name = "RequestAuthorization")]
    fn request_authorization(&self, device: ObjectPath<'_>) -> zbus::fdo::Result<()> {
        let mac = mac_from_device_path(device.as_str()).unwrap_or_default();
        warn!(%mac, "rejecting unauthenticated authorization request");
        Err(zbus::fdo::Error::AccessDenied(
            "authenticated pairing required".into(),
        ))
    }

    #[zbus(name = "Cancel")]
    fn cancel(&self) {
        debug!("pairing cancelled by BlueZ");
    }
}

/// Optional `DisplayYesNo` BlueZ pairing agent. Never registered automatically
/// by [`HogpServer::start`] so the desktop's own Bluetooth agent stays in
/// charge unless the caller explicitly opts in (`request_default` replaces the
/// desktop agent only while registered, so production UI should integrate with
/// the desktop agent instead).
pub struct PairingAgent {
    conn: zbus::Connection,
}

impl PairingAgent {
    pub async fn register(
        conn: &zbus::Connection,
        request_default: bool,
        callback: PairingCallback,
    ) -> Result<Self, BtError> {
        conn.object_server()
            .at(AGENT_PATH, BluezPairingAgent { callback })
            .await
            .map_err(|e| BtError::Bus(format!("serve Agent1: {e}")))?;
        let mgr = zbus::Proxy::new(conn, BLUEZ_SERVICE, "/org/bluez", AGENT_MANAGER_IFACE)
            .await
            .map_err(|e| BtError::Bluez(e.to_string()))?;
        let path = ObjectPath::try_from(AGENT_PATH).unwrap();
        mgr.call_method("RegisterAgent", &(path.clone(), "DisplayYesNo"))
            .await
            .map_err(|e| BtError::Bluez(format!("RegisterAgent: {e}")))?;
        if request_default {
            mgr.call_method("RequestDefaultAgent", &(path,))
                .await
                .map_err(|e| BtError::Bluez(format!("RequestDefaultAgent: {e}")))?;
        }
        Ok(Self { conn: conn.clone() })
    }

    pub async fn unregister(self) {
        if let Ok(mgr) =
            zbus::Proxy::new(&self.conn, BLUEZ_SERVICE, "/org/bluez", AGENT_MANAGER_IFACE).await
        {
            let path = ObjectPath::try_from(AGENT_PATH).unwrap();
            let _ = mgr.call_method("UnregisterAgent", &(path,)).await;
        }
        let _ = self
            .conn
            .object_server()
            .remove::<BluezPairingAgent, _>(AGENT_PATH)
            .await;
    }
}

// --- Adapter discovery & D-Bus helpers ---

pub async fn connect_bus(bus_address: Option<&str>) -> Result<zbus::Connection, BtError> {
    match bus_address {
        Some(addr) => zbus::connection::Builder::address(addr)
            .map_err(|e| BtError::Bus(e.to_string()))?
            .build()
            .await
            .map_err(|e| BtError::Bus(e.to_string())),
        None => zbus::Connection::system()
            .await
            .map_err(|e| BtError::Bus(e.to_string())),
    }
}

fn prop_str(props: &HashMap<String, OwnedValue>, key: &str) -> String {
    props
        .get(key)
        .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
        .unwrap_or_default()
}

fn prop_bool(props: &HashMap<String, OwnedValue>, key: &str) -> bool {
    props
        .get(key)
        .and_then(|v| bool::try_from(v.try_clone().ok()?).ok())
        .unwrap_or(false)
}

fn prop_bool_opt(props: &HashMap<String, OwnedValue>, key: &str) -> Option<bool> {
    props
        .get(key)
        .and_then(|v| bool::try_from(v.try_clone().ok()?).ok())
}

fn prop_u8(props: &HashMap<String, OwnedValue>, key: &str) -> u8 {
    props
        .get(key)
        .and_then(|v| u8::try_from(v.try_clone().ok()?).ok())
        .unwrap_or(0)
}

fn prop_str_vec(props: &HashMap<String, OwnedValue>, key: &str) -> Vec<String> {
    props
        .get(key)
        .and_then(|v| Vec::<String>::try_from(v.try_clone().ok()?).ok())
        .unwrap_or_default()
}

/// Lists all local BlueZ adapters and their HOGP-relevant capabilities.
pub async fn list_adapters(conn: &zbus::Connection) -> Result<Vec<AdapterCaps>, BtError> {
    let om = zbus::fdo::ObjectManagerProxy::builder(conn)
        .destination(BLUEZ_SERVICE)
        .and_then(|b| b.path("/"))
        .map_err(|e| BtError::Bus(e.to_string()))?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .map_err(|e| BtError::Bluez(e.to_string()))?;
    let objects = om
        .get_managed_objects()
        .await
        .map_err(|e| BtError::Bluez(format!("GetManagedObjects: {e}")))?;

    let mut out = Vec::new();
    for (path, ifaces) in objects {
        let Some(adapter) = ifaces
            .iter()
            .find_map(|(k, v)| (k.as_str() == ADAPTER_IFACE).then_some(v))
        else {
            continue;
        };
        let gatt_manager = ifaces.keys().any(|k| k.as_str() == GATT_MANAGER_IFACE);
        let adv_supported_instances = ifaces
            .iter()
            .find_map(|(k, v)| (k.as_str() == LE_ADV_MANAGER_IFACE).then_some(v))
            .map(|p| prop_u8(p, "SupportedInstances"))
            .unwrap_or(0);
        out.push(AdapterCaps {
            path: path.as_str().to_string(),
            address: prop_str(adapter, "Address"),
            version: prop_u8(adapter, "Version"),
            roles: prop_str_vec(adapter, "Roles"),
            gatt_manager,
            adv_supported_instances,
            powered: prop_bool(adapter, "Powered"),
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Seeds `PeerTable::devices` from currently known BlueZ `Device1` objects on
/// `adapter_path`.
async fn seed_adapter_devices(
    conn: &zbus::Connection,
    adapter_path: &str,
    shared: &Arc<SharedState>,
) {
    let Ok(builder) = zbus::fdo::ObjectManagerProxy::builder(conn)
        .destination(BLUEZ_SERVICE)
        .and_then(|b| b.path("/"))
    else {
        return;
    };
    let Ok(om) = builder
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
    else {
        return;
    };
    let Ok(objects) = om.get_managed_objects().await else {
        return;
    };
    let prefix = format!("{adapter_path}/dev_");
    let mut table = shared.peers.lock().unwrap();
    for (path, ifaces) in objects {
        let p = path.as_str();
        if !p.starts_with(&prefix) {
            continue;
        }
        let Some(mac) = mac_from_device_path(p) else {
            continue;
        };
        let Some(dev) = ifaces
            .iter()
            .find_map(|(k, v)| (k.as_str() == DEVICE_IFACE).then_some(v))
        else {
            continue;
        };
        let _ = table.update_device(
            mac,
            p.to_string(),
            Some(prop_bool(dev, "Connected")),
            Some(prop_bool(dev, "Paired")),
        );
    }
}

/// Unregisters and re-registers the HOGP GATT application so BlueZ clears
/// stale bonded CCCD caches and sends `Service Changed` to connected centrals,
/// causing them to re-subscribe and receive fresh isolated `AcquireNotify` fds.
async fn refresh_gatt_application(
    conn: &zbus::Connection,
    adapter_path: &str,
    gatt_lock: &tokio::sync::Mutex<()>,
) -> Result<(), BtError> {
    let _guard = gatt_lock.lock().await;
    let gatt_mgr = zbus::Proxy::new(conn, BLUEZ_SERVICE, adapter_path, GATT_MANAGER_IFACE)
        .await
        .map_err(|e| BtError::Bluez(e.to_string()))?;
    let root_path = ObjectPath::try_from(APP_ROOT).unwrap();
    let _ = gatt_mgr
        .call_method("UnregisterApplication", &(root_path.clone(),))
        .await;
    let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
    gatt_mgr
        .call_method("RegisterApplication", &(root_path, empty_opts))
        .await
        .map_err(|e| BtError::Bluez(format!("re-RegisterApplication: {e}")))?;
    info!(adapter = %adapter_path, "refreshed BLE HOGP GATT application to re-acquire sockets");
    Ok(())
}

/// Watches BlueZ `PropertiesChanged` on `org.bluez.Device1` under
/// `adapter_path` to detect disconnects and trigger GATT app refresh when a
/// bonded peer reconnects without BlueZ re-calling `AcquireNotify`.
async fn spawn_device_watcher(
    conn: zbus::Connection,
    adapter_path: String,
    shared: Arc<SharedState>,
    gatt_lock: Arc<tokio::sync::Mutex<()>>,
) -> Result<tokio::task::JoinHandle<()>, BtError> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(BLUEZ_SERVICE)
        .map_err(|e| BtError::Bus(e.to_string()))?
        .interface("org.freedesktop.DBus.Properties")
        .map_err(|e| BtError::Bus(e.to_string()))?
        .member("PropertiesChanged")
        .map_err(|e| BtError::Bus(e.to_string()))?
        .path_namespace(adapter_path.as_str())
        .map_err(|e| BtError::Bus(e.to_string()))?
        .build();
    let mut stream = zbus::MessageStream::for_match_rule(rule, &conn, Some(64))
        .await
        .map_err(|e| BtError::Bus(format!("device watcher match rule: {e}")))?;

    let prefix = format!("{adapter_path}/dev_");
    Ok(tokio::spawn(async move {
        while let Some(Ok(msg)) = stream.next().await {
            let Some(path) = msg.header().path().map(|p| p.as_str().to_string()) else {
                continue;
            };
            if !path.starts_with(&prefix) {
                continue;
            }
            let Some(mac) = mac_from_device_path(&path) else {
                continue;
            };
            let Ok((iface, changed, _invalidated)): Result<
                (String, HashMap<String, OwnedValue>, Vec<String>),
                _,
            > = msg.body().deserialize() else {
                continue;
            };
            if iface != DEVICE_IFACE {
                continue;
            }
            let connected = prop_bool_opt(&changed, "Connected");
            let paired = prop_bool_opt(&changed, "Paired");
            if connected.is_none() && paired.is_none() {
                continue;
            }
            let transition = shared
                .peers
                .lock()
                .unwrap()
                .update_device(mac, path, connected, paired);
            match transition {
                DeviceTransition::None => {}
                DeviceTransition::Disconnected { mac, device_path } => {
                    let _ = shared
                        .events
                        .send(PeerEvent::Disconnected { mac, device_path });
                }
                DeviceTransition::NeedsReacquireCheck { mac } => {
                    let conn = conn.clone();
                    let adapter_path = adapter_path.clone();
                    let shared = shared.clone();
                    let gatt_lock = gatt_lock.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(REACQUIRE_GRACE).await;
                        let need = shared
                            .peers
                            .lock()
                            .unwrap()
                            .should_refresh_for(&mac, Instant::now());
                        if need {
                            info!(%mac, "bonded peer reconnected without AcquireNotify; refreshing GATT app");
                            if let Err(e) =
                                refresh_gatt_application(&conn, &adapter_path, &gatt_lock).await
                            {
                                warn!(%mac, error = %e, "GATT application refresh failed");
                            }
                        }
                    });
                }
            }
        }
    }))
}

fn match_adapter<'a>(adapters: &'a [AdapterCaps], want: Option<&str>) -> Result<&'a AdapterCaps, BtError> {
    if let Some(w) = want {
        let full = if w.starts_with('/') {
            w.to_string()
        } else {
            format!("/org/bluez/{w}")
        };
        adapters
            .iter()
            .find(|a| a.path == full)
            .ok_or_else(|| BtError::Adapter(format!("adapter {full} not found")))
    } else {
        adapters
            .iter()
            .find(|a| a.check_hogp().is_ok())
            .or_else(|| adapters.first())
            .ok_or_else(|| BtError::Adapter("no Bluetooth adapter found".into()))
    }
}

/// Marks a paired BlueZ device `Trusted = true` so it can reconnect without
/// interactive authorization prompts.
pub async fn set_device_trusted(
    conn: &zbus::Connection,
    device_path: &str,
    trusted: bool,
) -> Result<(), BtError> {
    if mac_from_device_path(device_path).is_none() {
        return Err(BtError::Bluez(format!(
            "refusing invalid device path: {device_path}"
        )));
    }
    let proxy = zbus::fdo::PropertiesProxy::builder(conn)
        .destination(BLUEZ_SERVICE)
        .and_then(|b| b.path(device_path))
        .map_err(|e| BtError::Bus(e.to_string()))?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .map_err(|e| BtError::Bluez(e.to_string()))?;
    let iface = zbus::names::InterfaceName::from_static_str_unchecked(DEVICE_IFACE);
    proxy
        .set(iface.into(), "Trusted", Value::from(trusted))
        .await
        .map_err(|e| BtError::Bluez(format!("set Trusted on {device_path}: {e}")))
}

// --- Running HOGP Peripheral Server ---

struct ActiveAdv {
    path: String,
    discoverable: bool,
}

/// Running BlueZ BLE HOGP peripheral exposing composite Mouse + Keyboard GATT
/// services with strict per-peer `AcquireNotify` socket isolation (never
/// broadcasting via `PropertiesChanged`).
pub struct HogpServer {
    conn: zbus::Connection,
    caps: AdapterCaps,
    support: AdapterSupport,
    local_name: String,
    appearance: u16,
    discoverable_timeout_secs: Option<u16>,
    shared: Arc<SharedState>,
    gatt_lock: Arc<tokio::sync::Mutex<()>>,
    adv: tokio::sync::Mutex<Option<ActiveAdv>>,
    adv_seq: std::sync::atomic::AtomicU64,
    watcher: tokio::task::JoinHandle<()>,
}

impl HogpServer {
    pub async fn start(cfg: HogpConfig) -> Result<(Self, mpsc::UnboundedReceiver<PeerEvent>), BtError> {
        let conn = connect_bus(cfg.bus_address.as_deref()).await?;
        let adapters = list_adapters(&conn).await?;
        let caps = match_adapter(&adapters, cfg.adapter.as_deref())?.clone();
        let support = caps.check_hogp().map_err(BtError::Adapter)?;

        let (tx, rx) = mpsc::unbounded_channel();
        let shared = Arc::new(SharedState {
            peers: Mutex::new(PeerTable::new(cfg.allowed_macs)),
            events: tx,
        });
        let gatt_lock = Arc::new(tokio::sync::Mutex::new(()));

        seed_adapter_devices(&conn, &caps.path, &shared).await;
        let watcher =
            spawn_device_watcher(conn.clone(), caps.path.clone(), shared.clone(), gatt_lock.clone())
                .await?;

        if let Err(e) = serve_gatt_tree(&conn, &shared).await {
            watcher.abort();
            return Err(e);
        }

        {
            let _g = gatt_lock.lock().await;
            let gatt_mgr =
                zbus::Proxy::new(&conn, BLUEZ_SERVICE, caps.path.as_str(), GATT_MANAGER_IFACE)
                    .await
                    .map_err(|e| BtError::Bluez(e.to_string()))?;
            let root_path = ObjectPath::try_from(APP_ROOT).unwrap();
            let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
            if let Err(e) = gatt_mgr
                .call_method("RegisterApplication", &(root_path, empty_opts))
                .await
            {
                watcher.abort();
                remove_gatt_tree(&conn).await;
                return Err(BtError::Bluez(format!("RegisterApplication: {e}")));
            }
        }

        info!(
            adapter = %caps.path,
            addr = %caps.address,
            version = caps.version,
            sc = support.secure_connections,
            dual_role = support.concurrent_dual_role,
            "BLE HOGP GATT application registered"
        );

        let server = Self {
            conn,
            caps,
            support,
            local_name: cfg.local_name,
            appearance: cfg.appearance,
            discoverable_timeout_secs: cfg.discoverable_timeout_secs,
            shared,
            gatt_lock,
            adv: tokio::sync::Mutex::new(None),
            adv_seq: std::sync::atomic::AtomicU64::new(0),
            watcher,
        };

        if cfg.start_advertising {
            server.set_advertising(true, cfg.discoverable).await?;
        }
        Ok((server, rx))
    }

    pub fn connection(&self) -> &zbus::Connection {
        &self.conn
    }

    pub fn adapter_caps(&self) -> &AdapterCaps {
        &self.caps
    }

    pub fn adapter_support(&self) -> AdapterSupport {
        self.support
    }

    /// Snapshot of currently subscribed HOGP peers with live sockets.
    pub fn peers(&self) -> Vec<PeerStatus> {
        self.shared.peers.lock().unwrap().peer_statuses()
    }

    /// Starts, re-registers, or stops the BLE HOGP peripheral advertisement.
    /// Discoverable advertisements automatically apply `discoverable_timeout_secs`
    /// so pairing mode does not stay open indefinitely.
    pub async fn set_advertising(&self, enabled: bool, discoverable: bool) -> Result<(), BtError> {
        let mut guard = self.adv.lock().await;
        let adv_mgr = zbus::Proxy::new(
            &self.conn,
            BLUEZ_SERVICE,
            self.caps.path.as_str(),
            LE_ADV_MANAGER_IFACE,
        )
        .await
        .map_err(|e| BtError::Bluez(e.to_string()))?;

        if let Some(prev) = guard.take() {
            let p = ObjectPath::try_from(prev.path.as_str()).unwrap();
            let _ = adv_mgr.call_method("UnregisterAdvertisement", &(p,)).await;
            let _ = self
                .conn
                .object_server()
                .remove::<LeAdvertisement, _>(prev.path.as_str())
                .await;
        }

        if !enabled {
            return Ok(());
        }

        let seq = self
            .adv_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = format!("{ADV_PREFIX}/{seq}");
        let timeout = if discoverable {
            self.discoverable_timeout_secs.unwrap_or(0)
        } else {
            0
        };
        let adv = LeAdvertisement {
            local_name: self.local_name.clone(),
            appearance: self.appearance,
            discoverable,
            timeout,
            events: self.shared.events.clone(),
        };
        self.conn
            .object_server()
            .at(path.as_str(), adv)
            .await
            .map_err(|e| BtError::Bus(format!("serve LEAdvertisement1: {e}")))?;

        let obj_path = ObjectPath::try_from(path.as_str()).unwrap();
        let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
        if let Err(e) = adv_mgr
            .call_method("RegisterAdvertisement", &(obj_path, empty_opts))
            .await
        {
            let _ = self
                .conn
                .object_server()
                .remove::<LeAdvertisement, _>(path.as_str())
                .await;
            return Err(BtError::Bluez(format!("RegisterAdvertisement: {e}")));
        }

        info!(
            adapter = %self.caps.path,
            %path,
            discoverable,
            timeout,
            "BLE HOGP advertisement active"
        );
        *guard = Some(ActiveAdv { path, discoverable });
        Ok(())
    }

    pub async fn is_advertising(&self) -> Option<bool> {
        self.adv.lock().await.as_ref().map(|a| a.discoverable)
    }

    /// Sends one 7-byte mouse report strictly to `mac`'s isolated socket.
    pub fn send_mouse(&self, mac: &str, report: MouseReport) -> Result<(), SendError> {
        let Some(mac) = normalize_mac(mac) else {
            return Err(SendError::NotReady);
        };
        let bytes = report.bytes();
        self.shared
            .peers
            .lock()
            .unwrap()
            .send_socket(&mac, ReportKind::Mouse, &bytes)
    }

    /// Sends one 8-byte keyboard report strictly to `mac`'s isolated socket.
    pub fn send_keyboard(&self, mac: &str, report: KeyboardReport) -> Result<(), SendError> {
        let Some(mac) = normalize_mac(mac) else {
            return Err(SendError::NotReady);
        };
        let bytes = report.bytes();
        self.shared
            .peers
            .lock()
            .unwrap()
            .send_socket(&mac, ReportKind::Keyboard, &bytes)
    }

    /// Explicitly drops cached sockets for `mac`.
    pub fn forget_peer(&self, mac: &str) {
        if let Some(mac) = normalize_mac(mac)
            && let Some(device_path) = self.shared.peers.lock().unwrap().remove_peer(&mac)
        {
            let _ = self.shared.events.send(PeerEvent::Disconnected {
                mac,
                device_path,
            });
        }
    }

    /// Unregisters advertisement and GATT application, stops the device watcher,
    /// and closes all peer sockets.
    pub async fn shutdown(self) {
        self.watcher.abort();
        let _ = self.set_advertising(false, false).await;
        {
            let _g = self.gatt_lock.lock().await;
            if let Ok(gatt_mgr) = zbus::Proxy::new(
                &self.conn,
                BLUEZ_SERVICE,
                self.caps.path.as_str(),
                GATT_MANAGER_IFACE,
            )
            .await
            {
                let root_path = ObjectPath::try_from(APP_ROOT).unwrap();
                let _ = gatt_mgr
                    .call_method("UnregisterApplication", &(root_path,))
                    .await;
            }
        }
        self.shared.peers.lock().unwrap().peers.clear();
        remove_gatt_tree(&self.conn).await;
    }
}

async fn serve_gatt_tree(conn: &zbus::Connection, shared: &Arc<SharedState>) -> Result<(), BtError> {
    let srv = conn.object_server();
    let bus_err = |e: zbus::Error| BtError::Bus(e.to_string());

    srv.at(APP_ROOT, zbus::fdo::ObjectManager)
        .await
        .map_err(bus_err)?;

    // Human Interface Device Service (0x1812).
    // Device Information (0x180A) is already published by BlueZ itself
    // (`populate_devinfo_service`), and we do not publish a fake 100% Battery
    // Service (0x180F).
    let hid_svc = OwnedObjectPath::try_from(HID_SVC_PATH).unwrap();
    srv.at(
        HID_SVC_PATH,
        GattService {
            uuid: UUID_HID_SERVICE.into(),
        },
    )
    .await
    .map_err(bus_err)?;

    srv.at(
        HID_INFO_PATH,
        StaticCharacteristic {
            uuid: UUID_HID_INFO.into(),
            service: hid_svc.clone(),
            flags: vec!["encrypt-authenticated-read".into()],
            value: Mutex::new(HID_INFO_BYTES.to_vec()),
            writable_kind: None,
            shared: shared.clone(),
        },
    )
    .await
    .map_err(bus_err)?;

    srv.at(
        HID_MAP_PATH,
        StaticCharacteristic {
            uuid: UUID_REPORT_MAP.into(),
            service: hid_svc.clone(),
            flags: vec!["encrypt-authenticated-read".into()],
            value: Mutex::new(hogp_report_map()),
            writable_kind: None,
            shared: shared.clone(),
        },
    )
    .await
    .map_err(bus_err)?;

    srv.at(
        HID_CTRL_PATH,
        StaticCharacteristic {
            uuid: UUID_HID_CONTROL_POINT.into(),
            service: hid_svc.clone(),
            flags: vec![
                "write-without-response".into(),
                "encrypt-authenticated-write".into(),
            ],
            value: Mutex::new(vec![0x00]),
            writable_kind: Some(StaticWriteKind::ControlPoint),
            shared: shared.clone(),
        },
    )
    .await
    .map_err(bus_err)?;

    srv.at(
        HID_PROTO_PATH,
        StaticCharacteristic {
            uuid: UUID_PROTOCOL_MODE.into(),
            service: hid_svc.clone(),
            flags: vec![
                "encrypt-authenticated-read".into(),
                "write-without-response".into(),
                "encrypt-authenticated-write".into(),
            ],
            value: Mutex::new(vec![0x01]), // Report Protocol Mode only
            writable_kind: Some(StaticWriteKind::ProtocolMode),
            shared: shared.clone(),
        },
    )
    .await
    .map_err(bus_err)?;

    let mouse_chrc = OwnedObjectPath::try_from(HID_MOUSE_PATH).unwrap();
    srv.at(
        HID_MOUSE_PATH,
        ReportCharacteristic {
            kind: ReportKind::Mouse,
            uuid: UUID_REPORT.into(),
            service: hid_svc.clone(),
            flags: vec![
                "encrypt-authenticated-read".into(),
                "encrypt-authenticated-notify".into(),
            ],
            zero_report: vec![0u8; 7],
            shared: shared.clone(),
        },
    )
    .await
    .map_err(bus_err)?;

    srv.at(
        HID_MOUSE_REF_PATH,
        GattDescriptor {
            uuid: UUID_REPORT_REFERENCE.into(),
            characteristic: mouse_chrc,
            flags: vec!["encrypt-authenticated-read".into()],
            value: vec![MOUSE_REPORT_ID, 0x01], // Report ID 1, Input
        },
    )
    .await
    .map_err(bus_err)?;

    let kbd_chrc = OwnedObjectPath::try_from(HID_KBD_PATH).unwrap();
    srv.at(
        HID_KBD_PATH,
        ReportCharacteristic {
            kind: ReportKind::Keyboard,
            uuid: UUID_REPORT.into(),
            service: hid_svc,
            flags: vec![
                "encrypt-authenticated-read".into(),
                "encrypt-authenticated-notify".into(),
            ],
            zero_report: vec![0u8; 8],
            shared: shared.clone(),
        },
    )
    .await
    .map_err(bus_err)?;

    srv.at(
        HID_KBD_REF_PATH,
        GattDescriptor {
            uuid: UUID_REPORT_REFERENCE.into(),
            characteristic: kbd_chrc,
            flags: vec!["encrypt-authenticated-read".into()],
            value: vec![KEYBOARD_REPORT_ID, 0x01], // Report ID 2, Input
        },
    )
    .await
    .map_err(bus_err)?;

    Ok(())
}

async fn remove_gatt_tree(conn: &zbus::Connection) {
    let srv = conn.object_server();
    let _ = srv.remove::<GattDescriptor, _>(HID_MOUSE_REF_PATH).await;
    let _ = srv.remove::<GattDescriptor, _>(HID_KBD_REF_PATH).await;
    let _ = srv.remove::<ReportCharacteristic, _>(HID_MOUSE_PATH).await;
    let _ = srv.remove::<ReportCharacteristic, _>(HID_KBD_PATH).await;
    let _ = srv.remove::<StaticCharacteristic, _>(HID_INFO_PATH).await;
    let _ = srv.remove::<StaticCharacteristic, _>(HID_MAP_PATH).await;
    let _ = srv.remove::<StaticCharacteristic, _>(HID_CTRL_PATH).await;
    let _ = srv.remove::<StaticCharacteristic, _>(HID_PROTO_PATH).await;
    let _ = srv.remove::<GattService, _>(HID_SVC_PATH).await;
    let _ = srv.remove::<zbus::fdo::ObjectManager, _>(APP_ROOT).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses a composite HID Report Map and returns input bit counts per Report ID.
    fn input_bits_by_report_id(desc: &[u8]) -> HashMap<u8, usize> {
        let (mut size, mut count, mut report_id) = (0usize, 0usize, 0u8);
        let mut by_id: HashMap<u8, usize> = HashMap::new();
        let mut i = 0;
        while i < desc.len() {
            let prefix = desc[i];
            let len = match prefix & 0x03 {
                3 => 4,
                n => n as usize,
            };
            let data = &desc[i + 1..i + 1 + len];
            let value = data
                .iter()
                .rev()
                .fold(0usize, |acc, b| (acc << 8) | *b as usize);
            match prefix & 0xfc {
                0x74 => size = value,
                0x94 => count = value,
                0x84 => report_id = value as u8,
                0x80 => *by_id.entry(report_id).or_default() += size * count,
                _ => {}
            }
            i += 1 + len;
        }
        by_id
    }

    #[test]
    fn hogp_report_map_matches_hid_descriptors_and_report_sizes() {
        let map = hogp_report_map();
        assert_eq!(map.len(), MOUSE_DESCRIPTOR.len() + KEYBOARD_DESCRIPTOR.len() + 4);
        let bits = input_bits_by_report_id(&map);
        assert_eq!(bits.get(&MOUSE_REPORT_ID), Some(&(7 * 8)));
        assert_eq!(bits.get(&KEYBOARD_REPORT_ID), Some(&(8 * 8)));
        assert_eq!(bits.len(), 2);
        let open = map.windows(2).filter(|w| w[0] == 0xa1).count();
        let close = map.iter().filter(|&&b| b == 0xc0).count();
        assert_eq!(open, close);
    }

    #[test]
    fn pnp_id_encodes_usb_vid_pid_little_endian() {
        let pnp = pnp_id_bytes();
        assert_eq!(pnp[0], 0x02);
        assert_eq!(u16::from_le_bytes([pnp[1], pnp[2]]), VENDOR_ID);
        assert_eq!(u16::from_le_bytes([pnp[3], pnp[4]]), MOUSE_PRODUCT_ID);
        assert_eq!(u16::from_le_bytes([pnp[5], pnp[6]]), 0x0100);
    }

    #[test]
    fn mac_parsing_accepts_canonical_bluez_paths_and_rejects_junk() {
        assert_eq!(
            mac_from_device_path("/org/bluez/hci0/dev_aa_bb_cc_dd_ee_ff"),
            Some("AA:BB:CC:DD:EE:FF".into())
        );
        assert_eq!(
            mac_from_device_path("/org/bluez/hci12/dev_00_AA_01_02_00_02"),
            Some("00:AA:01:02:00:02".into())
        );
        for bad in [
            "",
            "/org/bluez/hci0",
            "/org/bluez/hci/dev_AA_BB_CC_DD_EE_FF",
            "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_GG",
            "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF/service0001",
            "/org/other/hci0/dev_AA_BB_CC_DD_EE_FF",
            "/org/bluez/hci0/dev_AA:BB:CC:DD:EE:FF",
        ] {
            assert_eq!(mac_from_device_path(bad), None, "{bad}");
        }
        assert_eq!(normalize_mac("aa:bb:cc:dd:ee:ff"), Some("AA:BB:CC:DD:EE:FF".into()));
        assert_eq!(normalize_mac("AA-BB-CC-DD-EE-FF"), None);
    }

    #[test]
    fn adapter_caps_check_enforces_peripheral_gatt_and_advertising() {
        let ok = AdapterCaps {
            path: "/org/bluez/hci0".into(),
            address: "00:11:22:33:44:55".into(),
            version: 12,
            roles: vec!["central".into(), "peripheral".into(), "central-peripheral".into()],
            gatt_manager: true,
            adv_supported_instances: 3,
            powered: true,
        };
        assert_eq!(
            ok.check_hogp().unwrap(),
            AdapterSupport {
                dual_role_spec: true,
                secure_connections: true,
                concurrent_dual_role: true,
            }
        );

        let no_periph = AdapterCaps { roles: vec!["central".into()], ..ok.clone() };
        assert!(no_periph.check_hogp().is_err());

        let no_adv = AdapterCaps { adv_supported_instances: 0, ..ok.clone() };
        assert!(no_adv.check_hogp().is_err());

        let no_gatt = AdapterCaps { gatt_manager: false, ..ok.clone() };
        assert!(no_gatt.check_hogp().is_err());

        let old_bt = AdapterCaps {
            version: BT_VERSION_4_1,
            roles: vec!["central".into(), "peripheral".into()],
            ..ok
        };
        assert_eq!(
            old_bt.check_hogp().unwrap(),
            AdapterSupport {
                dual_role_spec: true,
                secure_connections: false,
                concurrent_dual_role: false,
            }
        );
    }

    #[test]
    fn read_with_offset_handles_bounds_safely() {
        let data = b"abcdef";
        assert_eq!(slice_with_offset(data, 0).unwrap(), b"abcdef");
        assert_eq!(slice_with_offset(data, 4).unwrap(), b"ef");
        assert_eq!(slice_with_offset(data, 6).unwrap(), b"");
        assert!(slice_with_offset(data, 7).is_err());
    }

    #[test]
    fn seqpacket_pair_delivers_reports_and_detects_disconnect() {
        let (a, b) = create_seqpacket_pair().unwrap();
        let mouse = MouseReport { buttons: 1, dx: -12, dy: 340, wheel: -1, pan: 2 };
        send_seqpacket(&a, &mouse.bytes()).unwrap();
        let mut buf = [0u8; 32];
        let n = unsafe {
            libc::recv(b.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), libc::MSG_DONTWAIT)
        };
        assert_eq!(n, 7);
        assert_eq!(&buf[..7], &mouse.bytes());

        drop(b);
        assert!(fd_hung_up(&a));
        assert_eq!(send_seqpacket(&a, &mouse.bytes()), Err(SendError::Disconnected));
    }

    #[test]
    fn peer_table_isolates_peers_and_enforces_allowlist() {
        let mut table = PeerTable::new(None);
        let (m1_a, m1_b) = create_seqpacket_pair().unwrap();
        let (k1_a, _k1_b) = create_seqpacket_pair().unwrap();
        let (m2_a, m2_b) = create_seqpacket_pair().unwrap();

        assert!(
            !table
                .insert("00:AA:01:01:00:01".into(), "/org/bluez/hci0/dev_00_AA_01_01_00_01".into(), ReportKind::Mouse, 512, m1_a)
                .unwrap()
        );
        assert!(
            table
                .insert("00:AA:01:01:00:01".into(), "/org/bluez/hci0/dev_00_AA_01_01_00_01".into(), ReportKind::Keyboard, 512, k1_a)
                .unwrap()
        );
        assert!(
            !table
                .insert("00:AA:01:02:00:02".into(), "/org/bluez/hci0/dev_00_AA_01_02_00_02".into(), ReportKind::Mouse, 512, m2_a)
                .unwrap()
        );

        let r = MouseReport { dx: 42, ..Default::default() };
        table.send_socket("00:AA:01:01:00:01", ReportKind::Mouse, &r.bytes()).unwrap();

        let mut b1 = [0u8; 16];
        let n1 = unsafe { libc::recv(m1_b.as_raw_fd(), b1.as_mut_ptr().cast(), b1.len(), libc::MSG_DONTWAIT) };
        assert_eq!(n1, 7);
        assert_eq!(&b1[..7], &r.bytes());

        let mut b2 = [0u8; 16];
        let n2 = unsafe { libc::recv(m2_b.as_raw_fd(), b2.as_mut_ptr().cast(), b2.len(), libc::MSG_DONTWAIT) };
        assert_eq!(n2, -1);

        let mut restricted = PeerTable::new(Some(HashSet::from(["00:AA:01:01:00:01".into()])));
        let (s_a, _s_b) = create_seqpacket_pair().unwrap();
        assert!(
            restricted
                .insert("00:AA:01:99:00:99".into(), "/org/bluez/hci0/dev_00_AA_01_99_00_99".into(), ReportKind::Mouse, 512, s_a)
                .is_err()
        );
    }

    #[test]
    fn bonded_reconnect_requests_reacquire_and_respects_cooldown() {
        let mut table = PeerTable::new(Some(HashSet::from(["00:AA:01:01:00:01".into()])));
        let tab = "00:AA:01:01:00:01";
        let stranger = "00:AA:01:09:00:09";

        let (m_a, m_b) = create_seqpacket_pair().unwrap();
        let (k_a, k_b) = create_seqpacket_pair().unwrap();
        table.insert(tab.into(), "/org/bluez/hci0/dev_00_AA_01_01_00_01".into(), ReportKind::Mouse, 512, m_a).unwrap();
        table.insert(tab.into(), "/org/bluez/hci0/dev_00_AA_01_01_00_01".into(), ReportKind::Keyboard, 512, k_a).unwrap();

        // Disconnect clears sockets; sending returns NotReady (never broadcasts).
        drop(m_b);
        drop(k_b);
        assert_eq!(
            table.update_device(tab.into(), "/org/bluez/hci0/dev_00_AA_01_01_00_01".into(), Some(false), None),
            DeviceTransition::Disconnected {
                mac: tab.into(),
                device_path: "/org/bluez/hci0/dev_00_AA_01_01_00_01".into(),
            }
        );
        assert_eq!(
            table.send_socket(tab, ReportKind::Mouse, &MouseReport::default().bytes()),
            Err(SendError::NotReady)
        );

        // Stranger reconnecting never triggers a GATT refresh.
        assert_eq!(
            table.update_device(stranger.into(), "/org/bluez/hci0/dev_00_AA_01_09_00_09".into(), Some(true), Some(true)),
            DeviceTransition::None
        );

        // Allowed bonded peer reconnecting triggers a reacquire check, rate-limited by cooldown.
        assert_eq!(
            table.update_device(tab.into(), "/org/bluez/hci0/dev_00_AA_01_01_00_01".into(), Some(true), None),
            DeviceTransition::NeedsReacquireCheck { mac: tab.into() }
        );
        let t0 = Instant::now();
        assert!(table.should_refresh_for(tab, t0));
        assert!(!table.should_refresh_for(tab, t0 + Duration::from_millis(500)));
        assert!(table.should_refresh_for(tab, t0 + REFRESH_COOLDOWN));
    }
}
