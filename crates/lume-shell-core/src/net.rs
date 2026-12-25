//! Networking as the bar and Wi-Fi island show it, from NetworkManager over
//! D-Bus and `/proc/net/wireless`: Wi-Fi (radio, link, SSID, live kernel
//! signal, AP list, scan, connect), default route (tether, cable, Wi-Fi:
//! Uplink.qml) and active VPNs (Vpn.qml).

use std::collections::HashMap;
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use lume_settings_core::wifi_connect::{self, Failure};

use crate::dbus::{self, Changes};
use crate::hypr::publish;

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const NM_WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const NM_AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const NM_SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const NM_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const NM_CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const DBUS_PROPS: &str = "org.freedesktop.DBus.Properties";

/// `NM_802_11_AP_FLAGS_PRIVACY` (WEP / privacy bit in `AccessPoint.Flags`).
const AP_FLAG_PRIVACY: u32 = 0x1;

const PROC_WIRELESS: &str = "/proc/net/wireless";
/// Zero-fork `/proc/net/wireless` poll cadence while connected to Wi-Fi
/// (Network.qml: 2 s, dead while disconnected).
const WIRELESS_POLL: Duration = Duration::from_secs(2);
/// EMA weight on raw dBm samples (~6 s time constant at a 2 s tick, matching
/// Network.qml `_smoothDbm`).
const EMA_ALPHA: f64 = 0.35;
const AP_DEBOUNCE: Duration = Duration::from_millis(150);
const SCAN_TIMEOUT: Duration = Duration::from_secs(20);

/// NetworkManager's `NM_DEVICE_STATE_ACTIVATED`.
const NM_UP: u32 = 100;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Path {
    #[default]
    None,
    Tether,
    Lan,
    Wifi,
    Other,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub wifi_enabled: bool,
    pub wifi_connected: bool,
    pub ssid: String,
    /// Live Wi-Fi link strength (0 to 100), read from `/proc/net/wireless`
    /// with NM `Strength` as fallback; only republished when its bar band
    /// (`signal_bars`) changes so 1 % jitter does not wake the UI.
    pub signal: u8,
    /// Active Wi-Fi interface name (e.g. `wlan0`), empty if none.
    pub wifi_iface: String,
    /// What the default route goes through.
    pub path: Path,
    /// Two default routes with the same metric.
    pub tie: bool,
    pub tether_present: bool,
    pub lan_present: bool,
    /// NetworkManager's device state of the cable (100 = up).
    pub lan_state: u32,
    /// The names of the VPN and WireGuard connections up.
    pub vpns: Vec<String>,
}

impl State {
    /// The uplink pill shows when there is a phone tether or a live cable.
    pub fn uplink_shown(&self) -> bool {
        self.tether_present || (self.lan_present && self.lan_state >= 30)
    }

    /// What the machine is on the network by, in words: the Wi-Fi's name, the
    /// cable or the phone. `None`: nothing. A VPN and the bridges of containers
    /// are not it: under them it is what they go through.
    pub fn link_name(&self) -> Option<String> {
        let wifi = || self.wifi_connected.then(|| if self.ssid.is_empty() { "Wi-Fi".into() } else { self.ssid.clone() });
        let cable = || (self.lan_state == NM_UP).then(|| "Ethernet".to_string());
        match self.path {
            Path::Lan => Some("Ethernet".into()),
            Path::Tether => Some("Phone".into()),
            Path::Wifi => wifi().or_else(cable),
            Path::None => cable().or_else(wifi),
            Path::Other => cable().or_else(wifi).or_else(|| self.tether_present.then(|| "Phone".into())),
        }
    }
}

/// One Wi-Fi network as listed by the Wi-Fi island (deduplicated per SSID).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ap {
    pub ssid: String,
    pub signal: u8,
    pub secure: bool,
    pub in_use: bool,
    pub path: String,
}

/// Maps a 0..=100 Wi-Fi signal percentage to the bar glyph's discrete arc
/// count, matching `WifiSignalIcon.qml` (`signal > 66 ? 3 : signal > 33 ? 2 : 1`)
/// and `lume-bar`'s `glyphs::wifi`.
///
/// The bar service only republishes `State::signal` when this band changes so
/// single-percent RSSI fluctuations never wake the UI.
pub fn signal_bars(signal: u8) -> u8 {
    if signal > 66 {
        3
    } else if signal > 33 {
        2
    } else {
        1
    }
}

/// NetworkManager's own dBm-to-quality curve (`nm_wifi_utils_level_to_quality`):
/// -40 dBm or better = 100, -85 dBm or worse = 0, linear in between with
/// truncated integer division so it agrees digit-for-digit with `nmcli`.
fn dbm_to_percent(dbm: i32) -> u8 {
    let clamped = dbm.clamp(-85, -40);
    (100 - (100 * (clamped + 40).abs()) / 45) as u8
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcLevel {
    Dbm(i32),
    Link(i32),
}

/// Parses one interface's row from `/proc/net/wireless`.
///
/// Format: `" wlan0: 0000   70.  -32.  -256   0 0 0 1 13   0"`.
/// Splits on `:` first because wide status fields can run into the name.
/// `-256` (and anything `<= -120`) is the kernel's "not available" sentinel
/// and returns `None` so callers fall back to NetworkManager's `Strength`.
fn parse_proc_wireless(text: &str, iface: &str) -> Option<ProcLevel> {
    if iface.is_empty() {
        return None;
    }
    for line in text.lines() {
        let Some((name, rest)) = line.split_once(':') else { continue };
        if name.trim() != iface {
            continue;
        }
        let mut fields = rest.split_whitespace();
        let _status = fields.next()?;
        let link = fields.next()?.trim_end_matches('.').parse::<i32>().ok();
        let level = fields.next()?.trim_end_matches('.').parse::<i32>().ok();
        if let Some(dbm) = level {
            if dbm < 0 && dbm > -120 {
                return Some(ProcLevel::Dbm(dbm));
            }
            if dbm <= -120 {
                // -256 is the kernel's unavailable sentinel: fall back to NM.
                return None;
            }
        }
        // Positive level is a driver-specific quality unit; use link out of 70.
        if let Some(link) = link {
            return Some(ProcLevel::Link(link));
        }
        return None;
    }
    None
}

/// Exponential moving average over raw dBm readings (the physical quantity),
/// resetting on disconnect or SSID change so a new link never inherits the
/// previous AP's level.
#[derive(Default)]
struct SignalFilter {
    dbm_avg: Option<f64>,
}

impl SignalFilter {
    fn reset(&mut self) {
        self.dbm_avg = None;
    }

    fn sample(&mut self, proc_text: Option<&str>, iface: &str, nm_fallback: u8) -> u8 {
        match proc_text.and_then(|t| parse_proc_wireless(t, iface)) {
            Some(ProcLevel::Dbm(dbm)) => {
                let avg = match self.dbm_avg {
                    None => dbm as f64,
                    Some(prev) => prev * (1.0 - EMA_ALPHA) + (dbm as f64) * EMA_ALPHA,
                };
                self.dbm_avg = Some(avg);
                dbm_to_percent(avg.round() as i32)
            }
            Some(ProcLevel::Link(link)) => {
                ((link as f64 * 100.0 / 70.0).round() as i32).clamp(0, 100) as u8
            }
            None => {
                // No live level any more: NM's `Strength` takes over, and its
                // signals count again (`is_noise`).
                self.dbm_avg = None;
                nm_fallback
            }
        }
    }
}

fn i64_prop(p: &dbus::Props, k: &str) -> i64 {
    p.get(k).and_then(|v| i64::try_from(v.try_clone().ok()?).ok()).unwrap_or(-1)
}

struct Dev {
    iface: String,
    state: u32,
    gw: String,
}

const PROC_ROUTE: &str = "/proc/net/route";
/// Route flags from `linux/route.h`.
const RTF_UP: u32 = 0x1;
const RTF_REJECT: u32 = 0x200;

/// Interface of the IPv4 default route and whether the best two tie on their
/// metric, from the text of `/proc/net/route` (the kernel's main table: what
/// `ip -4 route show default` prints, without a process for it).
fn parse_proc_route(text: &str) -> (String, bool) {
    let mut routes: Vec<(u32, &str)> = Vec::new();
    for line in text.lines().skip(1) {
        // Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT
        let f: Vec<&str> = line.split_whitespace().collect();
        let [iface, "00000000", _, flags, _, _, metric, "00000000", ..] = f[..] else { continue };
        let flags = u32::from_str_radix(flags, 16).unwrap_or(0);
        if flags & RTF_UP == 0 {
            continue;
        }
        // An unreachable/blackhole default goes through no interface ("*").
        let iface = if flags & RTF_REJECT != 0 { "" } else { iface };
        routes.push((metric.parse().unwrap_or(0), iface));
    }
    // Stable: equal metrics keep the kernel's order, whose first one wins.
    routes.sort_by_key(|(metric, _)| *metric);
    let Some((metric, iface)) = routes.first() else { return (String::new(), false) };
    let tie = routes.get(1).is_some_and(|(second, _)| second == metric);
    ((*iface).to_string(), tie)
}

/// Reading procfs never waits on a device, so it stays on the async thread.
pub(crate) fn default_routes() -> (String, bool) {
    parse_proc_route(&std::fs::read_to_string(PROC_ROUTE).unwrap_or_default())
}

/// True for the NetworkManager signals that cannot change what [`read`]
/// returns. While Wi-Fi is up these are nearly all of them: the neighbours'
/// access points coming, going and changing strength, and the link's bitrate.
/// Anything not recognised counts as a change.
///
/// `strength_matters`: the kernel gives no dBm for this link, so the shown
/// signal comes from the access point's `Strength`.
pub(crate) fn is_noise(msg: &zbus::Message, strength_matters: bool) -> bool {
    const AP_PREFIX: &str = "/org/freedesktop/NetworkManager/AccessPoint/";
    let header = msg.header();
    let (Some(path), Some(iface), Some(member)) = (header.path(), header.interface(), header.member()) else {
        return false;
    };
    match (iface.as_str(), member.as_str()) {
        (NM_WIRELESS, "AccessPointAdded" | "AccessPointRemoved") => true,
        ("org.freedesktop.DBus.ObjectManager", "InterfacesAdded") => msg
            .body()
            .deserialize::<(OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>)>()
            .is_ok_and(|(object, _)| object.as_str().starts_with(AP_PREFIX)),
        ("org.freedesktop.DBus.ObjectManager", "InterfacesRemoved") => msg
            .body()
            .deserialize::<(OwnedObjectPath, Vec<String>)>()
            .is_ok_and(|(object, _)| object.as_str().starts_with(AP_PREFIX)),
        (DBUS_PROPS, "PropertiesChanged") => {
            if path.as_str().starts_with(AP_PREFIX) {
                return !strength_matters;
            }
            let body = msg.body();
            let Ok((changed_iface, changed, invalidated)) =
                body.deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
            else {
                return false;
            };
            let quiet: &[&str] = match changed_iface.as_str() {
                NM_WIRELESS => &["AccessPoints", "Bitrate", "LastScan"],
                NM_DEVICE => &["AvailableConnections"],
                "org.freedesktop.NetworkManager.Device.Statistics" => return true,
                _ => return false,
            };
            changed.keys().chain(&invalidated).all(|k| quiet.contains(&k.as_str()))
        }
        _ => false,
    }
}

/// Returns `(state, nm_cached_signal)` from NetworkManager.
async fn read(conn: &zbus::Connection) -> (State, u8) {
    let nm = dbus::props(conn, NM, NM_PATH, NM).await;
    let mut state = State { wifi_enabled: dbus::b(&nm, "WirelessEnabled"), ..Default::default() };
    let mut nm_signal = 0u8;
    let (mut tether, mut lan, mut wifi): (Option<Dev>, Option<Dev>, Option<Dev>) = (None, None, None);
    for dev_path in dbus::paths(&nm, "Devices") {
        let d = dbus::props(conn, NM, &dev_path, NM_DEVICE).await;
        let kind = dbus::u(&d, "DeviceType");
        if kind != 1 && kind != 2 {
            continue;
        }
        let st = dbus::u(&d, "State");
        let ip4 = dbus::path(&d, "Ip4Config");
        let gw = if ip4.len() > 1 {
            dbus::s(&dbus::props(conn, NM, &ip4, "org.freedesktop.NetworkManager.IP4Config").await, "Gateway")
        } else {
            String::new()
        };
        let dev = Dev { iface: dbus::s(&d, "Interface"), state: st, gw };
        let better = |slot: &Option<Dev>| slot.as_ref().is_none_or(|o| st > o.state);
        if kind == 1 {
            let drv = dbus::s(&d, "Driver");
            if matches!(drv.as_str(), "rndis_host" | "cdc_ncm" | "cdc_ether" | "ipheth") {
                if better(&tether) {
                    tether = Some(dev);
                }
            } else if st > 10 && better(&lan) {
                lan = Some(dev);
            }
        } else {
            if st == 100 {
                let w = dbus::props(conn, NM, &dev_path, NM_WIRELESS).await;
                let ap = dbus::path(&w, "ActiveAccessPoint");
                if ap.len() > 1 {
                    let a = dbus::props(conn, NM, &ap, NM_AP).await;
                    state.ssid = String::from_utf8_lossy(&dbus::bytes(&a, "Ssid")).into_owned();
                    nm_signal = dbus::y(&a, "Strength");
                    state.signal = nm_signal;
                }
                state.wifi_connected = true;
            }
            if better(&wifi) {
                wifi = Some(dev);
            }
        }
    }
    for ac in dbus::paths(&nm, "ActiveConnections") {
        let a = dbus::props(conn, NM, &ac, "org.freedesktop.NetworkManager.Connection.Active").await;
        let kind = dbus::s(&a, "Type");
        if (kind == "vpn" || kind == "wireguard") && dbus::u(&a, "State") == 2 {
            state.vpns.push(dbus::s(&a, "Id"));
        }
    }
    let (default, tie) = default_routes();
    state.tie = tie;
    let is = |d: &Option<Dev>| d.as_ref().is_some_and(|d| d.iface == default);
    state.path = if default.is_empty() {
        Path::None
    } else if is(&tether) {
        Path::Tether
    } else if is(&lan) {
        Path::Lan
    } else if is(&wifi) {
        Path::Wifi
    } else {
        Path::Other
    };
    state.tether_present = tether.is_some();
    state.lan_present = lan.is_some();
    state.lan_state = lan.as_ref().map(|d| d.state).unwrap_or(0);
    if let Some(w) = wifi {
        state.wifi_iface = w.iface;
        let _ = w.gw;
    }
    (state, nm_signal)
}

async fn sync_from_nm(
    conn: &zbus::Connection,
    current: &mut State,
    nm_signal: &mut u8,
    filter: &mut SignalFilter,
    tx: &watch::Sender<State>,
) {
    let (mut next, raw_nm_signal) = read(conn).await;
    *nm_signal = raw_nm_signal;
    if !next.wifi_connected || next.wifi_iface.is_empty() {
        filter.reset();
        next.signal = 0;
    } else {
        let same_link = current.wifi_connected
            && current.ssid == next.ssid
            && current.wifi_iface == next.wifi_iface;
        if !same_link {
            filter.reset();
            // Read the kernel's live RSSI right away so connecting shows the
            // real signal on the first frame instead of waiting 2 s (Network.qml).
            let text = tokio::fs::read_to_string(PROC_WIRELESS).await.ok();
            next.signal = filter.sample(text.as_deref(), &next.wifi_iface, *nm_signal);
        } else if filter.dbm_avg.is_some() {
            // Keep the 2 s timer as the sole EMA clock so unrelated NM signal
            // bursts neither skew the time constant nor wake the UI.
            next.signal = current.signal;
        } else {
            // Still on fallback (e.g. -256 sentinel): reflect NM band changes only.
            next.signal = if signal_bars(*nm_signal) == signal_bars(current.signal) {
                current.signal
            } else {
                *nm_signal
            };
        }
    }
    *current = next;
    publish(tx, current.clone());
}

pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    tokio::spawn(async move {
        let mut current = State::default();
        let mut nm_signal = 0u8;
        let mut filter = SignalFilter::default();
        loop {
            let Ok(conn) = zbus::Connection::system().await else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            // Subscribe before the first read: no change slips in between.
            let changes = Changes::new(&conn, NM, Duration::from_millis(150)).await;
            sync_from_nm(&conn, &mut current, &mut nm_signal, &mut filter, &tx).await;
            let Some(mut changes) = changes else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let mut poll_at = (current.wifi_connected && !current.wifi_iface.is_empty())
                .then(|| tokio::time::Instant::now() + WIRELESS_POLL);
            // NetworkManager signals every change (and much that is none, see
            // `is_noise`); the route table settles a moment after the device
            // does: read again shortly after. While
            // connected to Wi-Fi, poll `/proc/net/wireless` every 2 s without
            // forking and publish only when the bar band changes.
            loop {
                let strength_matters = filter.dbm_avg.is_none();
                tokio::select! {
                    ev = changes.next_where(|msg| !is_noise(msg, strength_matters)) => {
                        if ev.is_none() {
                            break;
                        }
                        sync_from_nm(&conn, &mut current, &mut nm_signal, &mut filter, &tx).await;
                        tokio::time::sleep(Duration::from_millis(600)).await;
                        sync_from_nm(&conn, &mut current, &mut nm_signal, &mut filter, &tx).await;
                        poll_at = (current.wifi_connected && !current.wifi_iface.is_empty())
                            .then(|| tokio::time::Instant::now() + WIRELESS_POLL);
                    }
                    _ = async {
                        match poll_at {
                            Some(deadline) => tokio::time::sleep_until(deadline).await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if current.wifi_connected && !current.wifi_iface.is_empty() {
                            let text = tokio::fs::read_to_string(PROC_WIRELESS).await.ok();
                            let live = filter.sample(text.as_deref(), &current.wifi_iface, nm_signal);
                            if signal_bars(live) != signal_bars(current.signal) {
                                current.signal = live;
                                publish(&tx, current.clone());
                            }
                            poll_at = Some(tokio::time::Instant::now() + WIRELESS_POLL);
                        } else {
                            poll_at = None;
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    rx
}

/// Finds the best Wi-Fi device (`DeviceType == 2`, highest `State`) and
/// returns `(device_path, wireless_enabled)`.
async fn wifi_device(conn: &zbus::Connection) -> (Option<String>, bool) {
    let nm = dbus::props(conn, NM, NM_PATH, NM).await;
    let enabled = dbus::b(&nm, "WirelessEnabled");
    let mut best: Option<(String, u32)> = None;
    for dev_path in dbus::paths(&nm, "Devices") {
        let d = dbus::props(conn, NM, &dev_path, NM_DEVICE).await;
        if dbus::u(&d, "DeviceType") != 2 {
            continue;
        }
        let st = dbus::u(&d, "State");
        if best.as_ref().is_none_or(|(_, old)| st > *old) {
            best = Some((dev_path, st));
        }
    }
    (best.map(|(p, _)| p), enabled)
}

/// Deduplicates APs by SSID (preserving `in_use`, `secure`, and the strongest
/// signal), skips hidden/empty SSIDs, and sorts connected-first then strongest
/// signal (matching `WifiView.qml` `_applyList`).
fn normalize_aps(raw: Vec<Ap>) -> Vec<Ap> {
    let mut by_ssid: HashMap<String, Ap> = HashMap::new();
    for ap in raw {
        if ap.ssid.is_empty() {
            continue;
        }
        match by_ssid.get_mut(&ap.ssid) {
            Some(prev) => {
                if ap.in_use && !prev.in_use {
                    prev.path = ap.path;
                } else if !prev.in_use && ap.signal > prev.signal {
                    prev.path = ap.path;
                }
                prev.in_use |= ap.in_use;
                prev.secure |= ap.secure;
                if ap.signal > prev.signal {
                    prev.signal = ap.signal;
                }
            }
            None => {
                by_ssid.insert(ap.ssid.clone(), ap);
            }
        }
    }
    let mut out: Vec<Ap> = by_ssid.into_values().collect();
    out.sort_by(|a, b| {
        b.in_use
            .cmp(&a.in_use)
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    out
}

async fn access_points_with(conn: &zbus::Connection) -> Vec<Ap> {
    let (Some(dev_path), true) = wifi_device(conn).await else {
        return Vec::new();
    };
    let w = dbus::props(conn, NM, &dev_path, NM_WIRELESS).await;
    let active_ap = dbus::path(&w, "ActiveAccessPoint");
    let ap_paths: Vec<String> = conn
        .call_method(Some(NM), dev_path.as_str(), Some(NM_WIRELESS), "GetAllAccessPoints", &())
        .await
        .ok()
        .and_then(|m| m.body().deserialize::<Vec<OwnedObjectPath>>().ok())
        .map(|l| l.into_iter().map(|o| o.as_str().to_string()).collect())
        .unwrap_or_else(|| dbus::paths(&w, "AccessPoints"));

    let mut raw = Vec::with_capacity(ap_paths.len());
    for ap_path in ap_paths {
        let a = dbus::props(conn, NM, &ap_path, NM_AP).await;
        let ssid_bytes = dbus::bytes(&a, "Ssid");
        if ssid_bytes.is_empty() {
            continue;
        }
        let ssid = String::from_utf8_lossy(&ssid_bytes).trim_matches('\0').to_string();
        if ssid.is_empty() {
            continue;
        }
        let flags = dbus::u(&a, "Flags");
        let wpa = dbus::u(&a, "WpaFlags");
        let rsn = dbus::u(&a, "RsnFlags");
        let secure = (flags & AP_FLAG_PRIVACY) != 0 || wpa != 0 || rsn != 0;
        let in_use = active_ap.len() > 1 && ap_path == active_ap;
        raw.push(Ap { ssid, signal: dbus::y(&a, "Strength"), secure, in_use, path: ap_path });
    }
    normalize_aps(raw)
}

/// Lists the visible Wi-Fi networks from NetworkManager over D-Bus (cache-only,
/// zero forks, deduplicated per SSID, hidden networks excluded).
pub async fn access_points() -> Vec<Ap> {
    let Ok(conn) = zbus::Connection::system().await else { return Vec::new() };
    access_points_with(&conn).await
}

/// Checks whether a NetworkManager D-Bus signal can affect the AP list.
fn is_ap_signal_relevant(msg: &zbus::Message) -> bool {
    let hdr = msg.header();
    let member = hdr.member().map(|m| m.as_str()).unwrap_or("");
    if matches!(member, "AccessPointAdded" | "AccessPointRemoved") {
        return true;
    }
    if member != "PropertiesChanged" {
        return false;
    }
    let Ok((iface, changed, invalidated)) =
        msg.body().deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
    else {
        return false;
    };
    let touches = |keys: &[&str]| {
        keys.iter().any(|k| changed.contains_key(*k) || invalidated.iter().any(|x| x == k))
    };
    match iface.as_str() {
        NM_WIRELESS => touches(&["ActiveAccessPoint", "LastScan", "AccessPoints"]),
        NM_AP => touches(&["Strength", "Ssid", "Flags", "WpaFlags", "RsnFlags"]),
        NM => touches(&["WirelessEnabled", "Devices"]),
        NM_DEVICE => touches(&["State"]),
        _ => false,
    }
}

struct ApWatchStream {
    rx: mpsc::Receiver<Vec<Ap>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ApWatchStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl futures_util::Stream for ApWatchStream {
    type Item = Vec<Ap>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

/// Streams deduplicated Wi-Fi access points from NetworkManager over D-Bus
/// (`AccessPointAdded`, `AccessPointRemoved`, and relevant `PropertiesChanged`
/// debounced over 150 ms). Lives only while consumed: dropping the stream
/// aborts the task and drops its D-Bus match rules at once.
pub fn watch_aps() -> impl futures_util::Stream<Item = Vec<Ap>> + Send + 'static {
    let (tx, rx) = mpsc::channel(4);
    let task = tokio::spawn(async move {
        let mut last: Option<Vec<Ap>> = None;
        loop {
            let Ok(conn) = zbus::Connection::system().await else {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            };
            let initial = access_points_with(&conn).await;
            if last.as_ref() != Some(&initial) {
                if tx.send(initial.clone()).await.is_err() {
                    return;
                }
                last = Some(initial);
            }

            let rule_added = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender(NM)
                .and_then(|r| r.interface(NM_WIRELESS))
                .and_then(|r| r.member("AccessPointAdded"))
                .map(|r| r.build());
            let rule_removed = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender(NM)
                .and_then(|r| r.interface(NM_WIRELESS))
                .and_then(|r| r.member("AccessPointRemoved"))
                .map(|r| r.build());
            let rule_props = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender(NM)
                .and_then(|r| r.interface(DBUS_PROPS))
                .and_then(|r| r.member("PropertiesChanged"))
                .map(|r| r.build());
            let (Ok(r1), Ok(r2), Ok(r3)) = (rule_added, rule_removed, rule_props) else {
                return;
            };
            let (Ok(s1), Ok(s2), Ok(s3)) = (
                zbus::MessageStream::for_match_rule(r1, &conn, Some(32)).await,
                zbus::MessageStream::for_match_rule(r2, &conn, Some(32)).await,
                zbus::MessageStream::for_match_rule(r3, &conn, Some(64)).await,
            ) else {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            };
            let mut stream = futures_util::stream::select(futures_util::stream::select(s1, s2), s3);

            loop {
                let first = tokio::select! {
                    _ = tx.closed() => return,
                    m = stream.next() => m,
                };
                let Some(Ok(msg)) = first else { break };
                if !is_ap_signal_relevant(&msg) {
                    continue;
                }
                // Collapse a burst of relevant NM signals into one AP refresh.
                let mut deadline = tokio::time::Instant::now() + AP_DEBOUNCE;
                loop {
                    tokio::select! {
                        _ = tx.closed() => return,
                        r = tokio::time::timeout_at(deadline, stream.next()) => match r {
                            Ok(Some(Ok(m))) => {
                                if is_ap_signal_relevant(&m) {
                                    deadline = tokio::time::Instant::now() + AP_DEBOUNCE;
                                }
                            }
                            Ok(Some(Err(_))) | Ok(None) => break,
                            Err(_) => break,
                        }
                    }
                }
                let aps = access_points_with(&conn).await;
                if last.as_ref() != Some(&aps) {
                    if tx.send(aps.clone()).await.is_err() {
                        return;
                    }
                    last = Some(aps);
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    ApWatchStream { rx, task }
}

/// Triggers a Wi-Fi scan via `Device.Wireless.RequestScan({})` and waits for
/// `LastScan` to change (20 s timeout). Resolves when NetworkManager atomically
/// publishes the scan results, so the UI spinner matches the actual radio scan.
pub async fn request_scan() -> Result<(), String> {
    let conn = zbus::Connection::system().await.map_err(|e| e.to_string())?;
    let (Some(dev_path), true) = wifi_device(&conn).await else {
        return Err("Wi-Fi is disabled or unavailable".into());
    };
    let before = i64_prop(&dbus::props(&conn, NM, &dev_path, NM_WIRELESS).await, "LastScan");

    // Subscribe BEFORE calling RequestScan so a fast LastScan update is never missed.
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(NM)
        .and_then(|r| r.path(dev_path.as_str()))
        .and_then(|r| r.interface(DBUS_PROPS))
        .and_then(|r| r.member("PropertiesChanged"))
        .map_err(|e| e.to_string())?
        .build();
    let mut stream =
        zbus::MessageStream::for_match_rule(rule, &conn, Some(16)).await.map_err(|e| e.to_string())?;

    let opts: HashMap<&str, Value<'_>> = HashMap::new();
    conn.call_method(Some(NM), dev_path.as_str(), Some(NM_WIRELESS), "RequestScan", &(opts,))
        .await
        .map_err(|e| format!("RequestScan failed: {e}"))?;

    let now = i64_prop(&dbus::props(&conn, NM, &dev_path, NM_WIRELESS).await, "LastScan");
    if now != before {
        return Ok(());
    }

    let deadline = tokio::time::Instant::now() + SCAN_TIMEOUT;
    loop {
        match tokio::time::timeout_at(deadline, stream.next()).await {
            Ok(Some(Ok(msg))) => {
                if let Ok((iface, changed, _)) =
                    msg.body().deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
                    && iface == NM_WIRELESS
                    && changed
                        .get("LastScan")
                        .and_then(|v| i64::try_from(v.try_clone().ok()?).ok())
                        .is_some_and(|ts| ts != before)
                {
                    return Ok(());
                }
            }
            Ok(Some(Err(e))) => return Err(e.to_string()),
            Ok(None) => return Err("D-Bus stream closed during scan".into()),
            Err(_) => {
                let after = i64_prop(&dbus::props(&conn, NM, &dev_path, NM_WIRELESS).await, "LastScan");
                return if after != before { Ok(()) } else { Err("Wi-Fi scan timed out".into()) };
            }
        }
    }
}

/// Enables or disables the Wi-Fi radio over NetworkManager D-Bus (zero forks).
pub async fn set_wifi(on: bool) {
    let Ok(conn) = zbus::Connection::system().await else { return };
    let proxy = zbus::fdo::PropertiesProxy::builder(&conn)
        .destination(NM)
        .and_then(|b| b.path(NM_PATH))
        .map(|b| b.cache_properties(zbus::proxy::CacheProperties::No));
    let Ok(builder) = proxy else { return };
    let Ok(p) = builder.build().await else { return };
    let iface = zbus::names::InterfaceName::from_static_str_unchecked(NM);
    if let Err(err) = p.set(iface.into(), "WirelessEnabled", Value::from(on)).await {
        log::warn!("set_wifi({on}): {err}");
    }
}

/// Returns whether NetworkManager already has a saved Wi-Fi connection profile
/// for `ssid` (zero forks, read over D-Bus).
pub async fn is_known_ssid(ssid: &str) -> bool {
    let Ok(conn) = zbus::Connection::system().await else { return false };
    let Ok(reply) = conn
        .call_method(Some(NM), NM_SETTINGS_PATH, Some(NM_SETTINGS), "ListConnections", &())
        .await
    else {
        return false;
    };
    let Ok(paths) = reply.body().deserialize::<Vec<OwnedObjectPath>>() else { return false };
    for path in paths {
        let Ok(r) = conn
            .call_method(Some(NM), path.as_str(), Some(NM_CONNECTION), "GetSettings", &())
            .await
        else {
            continue;
        };
        let Ok(settings) = r.body().deserialize::<HashMap<String, HashMap<String, OwnedValue>>>() else {
            continue;
        };
        if settings.get("connection").map(|c| dbus::s(c, "type")).as_deref() != Some("802-11-wireless") {
            continue;
        }
        if let Some(w) = settings.get("802-11-wireless") {
            let bytes = dbus::bytes(w, "ssid");
            if String::from_utf8_lossy(&bytes) == ssid {
                return true;
            }
        }
    }
    false
}

/// Connects to a Wi-Fi network, on an explicit user action only: with a
/// password, an open or a saved one over D-Bus, the password never in the
/// arguments of a process; what is left via `nmcli device wifi connect`.
pub async fn connect(ssid: String, password: Option<String>) -> Result<(), Failure> {
    if let Some(pw) = password {
        return wifi_connect::connect(&ssid, &pw).await;
    }
    if let Some(ended) = wifi_connect::connect_without_password(&ssid).await {
        return ended;
    }
    let out = Command::new("nmcli")
        .args(["device", "wifi", "connect", &ssid])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output();
    // It gives up after 90 s, unless NetworkManager does not answer it.
    let out = tokio::time::timeout(Duration::from_secs(120), out)
        .await
        .map_err(|_| Failure::from("nmcli took too long"))?
        .map_err(|e| Failure::from(format!("failed to run nmcli: {e}")))?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let what = if stderr.is_empty() { format!("nmcli exited with {}", out.status) } else { stderr };
        Err(wifi_connect::nmcli_failed(&ssid, what).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_offline_only_with_nothing_connected() {
        let name = |s: State| s.link_name();
        let cable = State { path: Path::Lan, lan_present: true, lan_state: 100, ..Default::default() };
        // The Wi-Fi off, on, or waiting for a network: the cable is what it is on.
        assert_eq!(name(cable.clone()).as_deref(), Some("Ethernet"));
        assert_eq!(name(State { wifi_enabled: true, ..cable.clone() }).as_deref(), Some("Ethernet"));
        let wifi = State { path: Path::Wifi, wifi_enabled: true, wifi_connected: true, ssid: "Casa".into(), ..Default::default() };
        assert_eq!(name(wifi.clone()).as_deref(), Some("Casa"));
        assert_eq!(name(State { ssid: String::new(), ..wifi.clone() }).as_deref(), Some("Wi-Fi"));
        // Both: the one that is used.
        assert_eq!(name(State { lan_present: true, lan_state: 100, ..wifi.clone() }).as_deref(), Some("Casa"));
        assert_eq!(name(State { path: Path::Lan, lan_present: true, lan_state: 100, ..wifi.clone() }).as_deref(), Some("Ethernet"));
        // A VPN with the whole route: what is under it.
        assert_eq!(name(State { path: Path::Other, vpns: vec!["vfr".into()], ..cable.clone() }).as_deref(), Some("Ethernet"));
        assert_eq!(name(State { path: Path::Other, vpns: vec!["vfr".into()], ..wifi }).as_deref(), Some("Casa"));
        assert_eq!(name(State { path: Path::Tether, tether_present: true, ..Default::default() }).as_deref(), Some("Phone"));
        // A cable with no way out is still one; one unplugged is not.
        assert_eq!(name(State { path: Path::None, ..cable.clone() }).as_deref(), Some("Ethernet"));
        assert_eq!(name(State { path: Path::None, lan_state: 20, ..cable }), None);
        // Nothing, or only a bridge or a VPN with nothing under it.
        assert_eq!(name(State { wifi_enabled: true, ..Default::default() }), None);
        assert_eq!(name(State { path: Path::Other, vpns: vec!["vfr".into()], ..Default::default() }), None);
    }

    #[test]
    fn nm_dbm_curve_uses_truncated_division() {
        assert_eq!(dbm_to_percent(-30), 100);
        assert_eq!(dbm_to_percent(-40), 100);
        assert_eq!(dbm_to_percent(-85), 0);
        assert_eq!(dbm_to_percent(-95), 0);
        // -62 dBm: 100 - floor(2200 / 45) = 100 - 48 = 52
        assert_eq!(dbm_to_percent(-62), 52);
        // -63 dBm: 100 - floor(2300 / 45) = 100 - 51 = 49
        assert_eq!(dbm_to_percent(-63), 49);
    }

    #[test]
    fn proc_wireless_parses_dbm_and_rejects_unavailable_sentinel() {
        let sample = "\
Inter-| sta-|   Quality        |   Discarded packets               | Missed | WE
 face | tus | link level noise |  nwid  crypt   frag  retry   misc | beacon | 22
 wlan0: 0000   70.  -34.  -256        0      0      0      0      4        0
";
        assert_eq!(parse_proc_wireless(sample, "wlan0"), Some(ProcLevel::Dbm(-34)));
        assert_eq!(parse_proc_wireless(sample, "wlan1"), None);

        let sentinel = " wlan0: 0000   70.  -256  -256   0 0 0 0 0   0\n";
        assert_eq!(parse_proc_wireless(sentinel, "wlan0"), None);

        let mut f = SignalFilter::default();
        assert_eq!(f.sample(Some(sentinel), "wlan0", 77), 77);
        assert_eq!(f.sample(Some(sample), "wlan0", 50), 100);
    }

    const ROUTE_HEADER: &str =
        "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n";

    #[test]
    fn proc_route_finds_winner_and_tie() {
        let parse = |rows: &str| parse_proc_route(&format!("{ROUTE_HEADER}{rows}"));
        assert_eq!(parse_proc_route(""), (String::new(), false));
        // Routes to a network are not the default one.
        let docker = "docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0\n";
        assert_eq!(parse(docker), (String::new(), false));
        let wifi = "wlan0\t00000000\tB42FBD0A\t0003\t0\t0\t600\t00000000\t0\t0\t0\n";
        let cable = "enp4s0\t00000000\t0100000A\t0003\t0\t0\t100\t00000000\t0\t0\t0\n";
        let phone = "enp4s0f3u2\t00000000\t016433C6\t0003\t0\t0\t100\t00000000\t0\t0\t0\n";
        assert_eq!(parse(&format!("{wifi}{docker}")), ("wlan0".into(), false));
        assert_eq!(parse(&format!("{wifi}{cable}")), ("enp4s0".into(), false));
        assert_eq!(parse(&format!("{cable}{phone}{wifi}")), ("enp4s0".into(), true));
        // An unreachable default has no interface; a route that is down is none.
        let reject = "*\t00000000\t00000000\t0201\t0\t0\t50\t00000000\t0\t0\t0\n";
        assert_eq!(parse(&format!("{reject}{wifi}")), (String::new(), false));
        let down = "enp4s0\t00000000\t0100000A\t0002\t0\t0\t100\t00000000\t0\t0\t0\n";
        assert_eq!(parse(&format!("{down}{wifi}")), ("wlan0".into(), false));
    }

    fn signal<B: serde::Serialize + zbus::zvariant::DynamicType>(
        path: &str,
        iface: &str,
        member: &str,
        body: &B,
    ) -> zbus::Message {
        zbus::Message::signal(path, iface, member).unwrap().build(body).unwrap()
    }

    fn changed(path: &str, iface: &str, keys: &[&str]) -> zbus::Message {
        let props: HashMap<&str, Value<'_>> = keys.iter().map(|k| (*k, Value::from(1u32))).collect();
        signal(path, DBUS_PROPS, "PropertiesChanged", &(iface, props, Vec::<String>::new()))
    }

    #[test]
    fn neighbour_access_points_are_noise_but_link_changes_are_not() {
        let device = "/org/freedesktop/NetworkManager/Devices/3";
        let ap = "/org/freedesktop/NetworkManager/AccessPoint/17";
        for noise in [
            changed(device, NM_WIRELESS, &["Bitrate"]),
            changed(device, NM_WIRELESS, &["AccessPoints", "LastScan"]),
            changed(device, NM_DEVICE, &["AvailableConnections"]),
            changed(device, "org.freedesktop.NetworkManager.Device.Statistics", &["TxBytes"]),
            signal(device, NM_WIRELESS, "AccessPointRemoved", &OwnedObjectPath::try_from(ap).unwrap()),
            signal(
                "/org/freedesktop",
                "org.freedesktop.DBus.ObjectManager",
                "InterfacesRemoved",
                &(OwnedObjectPath::try_from(ap).unwrap(), vec![NM_AP]),
            ),
        ] {
            assert!(is_noise(&noise, true), "{noise:?}");
        }
        for change in [
            changed(device, NM_WIRELESS, &["Bitrate", "ActiveAccessPoint"]),
            changed(device, NM_DEVICE, &["State", "StateReason"]),
            changed(device, NM_DEVICE, &["Ip4Config", "AvailableConnections"]),
            changed(NM_PATH, NM, &["ActiveConnections"]),
            changed(NM_PATH, NM, &["WirelessEnabled"]),
            signal(device, NM_DEVICE, "StateChanged", &(100u32, 90u32, 0u32)),
            signal(
                "/org/freedesktop",
                "org.freedesktop.DBus.ObjectManager",
                "InterfacesRemoved",
                &(OwnedObjectPath::try_from(device).unwrap(), vec![NM_DEVICE]),
            ),
        ] {
            assert!(!is_noise(&change, false), "{change:?}");
        }
        // The strength of an access point only counts without a kernel level.
        let strength = changed(ap, NM_AP, &["Strength"]);
        assert!(is_noise(&strength, false));
        assert!(!is_noise(&strength, true));
    }

    #[test]
    fn losing_the_kernel_level_falls_back_to_strength() {
        let mut f = SignalFilter::default();
        f.sample(Some(" wlan0: 0000 70. -50. -256 0 0 0 0 0 0\n"), "wlan0", 0);
        assert!(f.dbm_avg.is_some());
        assert_eq!(f.sample(Some(" wlan0: 0000 70. -256 -256 0 0 0 0 0 0\n"), "wlan0", 42), 42);
        assert!(f.dbm_avg.is_none());
    }

    #[test]
    fn ema_smooths_dbm_and_resets_on_disconnect() {
        let mut f = SignalFilter::default();
        let low = " wlan0: 0000 30. -70. -256 0 0 0 0 0 0\n";
        let high = " wlan0: 0000 70. -50. -256 0 0 0 0 0 0\n";
        // First sample seeds the filter directly: -70 dBm -> 100 - floor(3000/45) = 34.
        assert_eq!(f.sample(Some(low), "wlan0", 0), 34);
        // Second sample: -70 * 0.65 + -50 * 0.35 = -63.0 -> 49 (smoothed, not 78).
        assert_eq!(f.sample(Some(high), "wlan0", 0), 49);
        // Reset drops history so a new link starts at its own level immediately.
        f.reset();
        // -50 dBm -> 100 - floor(1000/45) = 78.
        assert_eq!(f.sample(Some(high), "wlan0", 0), 78);
    }

    #[test]
    fn signal_bars_matches_wifi_glyph_thresholds() {
        assert_eq!(signal_bars(0), 1);
        assert_eq!(signal_bars(33), 1);
        assert_eq!(signal_bars(34), 2);
        assert_eq!(signal_bars(66), 2);
        assert_eq!(signal_bars(67), 3);
        assert_eq!(signal_bars(100), 3);
    }

    #[test]
    fn normalize_aps_dedupes_drops_hidden_and_sorts() {
        let aps = normalize_aps(vec![
            Ap { ssid: "".into(), signal: 99, secure: false, in_use: false, path: "/0".into() },
            Ap { ssid: "Cafe".into(), signal: 40, secure: false, in_use: false, path: "/1".into() },
            Ap { ssid: "Home".into(), signal: 50, secure: true, in_use: false, path: "/2".into() },
            Ap { ssid: "Home".into(), signal: 80, secure: true, in_use: true, path: "/3".into() },
            Ap { ssid: "Cafe".into(), signal: 72, secure: true, in_use: false, path: "/4".into() },
        ]);
        assert_eq!(aps.len(), 2);
        assert_eq!(aps[0].ssid, "Home");
        assert!(aps[0].in_use);
        assert_eq!(aps[0].signal, 80);
        assert_eq!(aps[0].path, "/3");
        assert_eq!(aps[1].ssid, "Cafe");
        assert!(!aps[1].in_use);
        assert!(aps[1].secure);
        assert_eq!(aps[1].signal, 72);
    }
}
