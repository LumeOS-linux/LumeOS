// SPDX-License-Identifier: GPL-3.0-or-later
//! Connecting to a Wi-Fi network with a password that was typed, over NetworkManager's D-Bus.
//!
//! `nmcli device wifi connect` takes the password as an argument only, and the arguments of a
//! process are there for every program of the machine to read. Here the password goes in a message
//! to NetworkManager and nowhere else: no process, no log, no error.
//!
//! It is tried in a profile of its own, a volatile one: in memory only, and NetworkManager drops it
//! when its connection ends. The one saved is not touched until the password has connected, so an
//! attempt cut short, or two at once, cannot leave a wrong one in its place.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::time::{Instant, sleep, timeout, timeout_at};
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

const SECURITY: &str = "802-11-wireless-security";

/// `NM_DEVICE_TYPE_WIFI`.
const TYPE_WIFI: u32 = 2;
/// `NM_802_11_AP_FLAGS_PRIVACY`.
const PRIVACY: u32 = 0x1;
/// `NM_802_11_AP_SEC_KEY_MGMT_*`.
const PSK: u32 = 0x100;
const SAE: u32 = 0x400;
const ENTERPRISE: u32 = 0x200 | 0x2000;
/// `NM_SETTINGS_UPDATE2_FLAG_*`.
const TO_DISK: u32 = 0x1;
/// `NM_SETTINGS_CONNECTION_FLAG_VOLATILE`.
const VOLATILE: u32 = 0x4;
/// `NM_ACTIVE_CONNECTION_STATE_*`.
const ACTIVATED: u32 = 2;
const DEACTIVATING: u32 = 3;
/// `NM_DEVICE_STATE_*`.
const PREPARE: u32 = 40;
const CONFIG: u32 = 50;
const NEED_AUTH: u32 = 60;
/// `NM_DEVICE_STATE_REASON_SUPPLICANT_DISCONNECT`: with [`NEED_AUTH`], the access point turned the
/// password down. One that took too long is left without a reason.
const TURNED_DOWN: u32 = 8;

/// What polkit, and the bus itself, answer who may not.
const DENIED: [&str; 3] = [
    "org.freedesktop.NetworkManager.PermissionDenied",
    "org.freedesktop.NetworkManager.Settings.PermissionDenied",
    "org.freedesktop.DBus.Error.AccessDenied",
];

type Settings = HashMap<String, HashMap<String, OwnedValue>>;

/// Why there is no connection, as far as NetworkManager says it. What it does not say is not guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    WrongPassword,
    NotAllowed,
    Other,
}

impl Why {
    /// What to tell who asked for it: the same everywhere.
    pub fn words(self) -> &'static str {
        match self {
            Why::WrongPassword => "Wrong password. Try again.",
            Why::NotAllowed => "You don’t have permission to connect to this network.",
            Why::Other => "Couldn’t connect. Try again.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub why: Why,
    /// Whether to ask for a password after it: not of who may not connect, nor for a network that has
    /// none.
    pub asks: bool,
    /// For the log. It never has the password.
    what: String,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.what)
    }
}

impl From<String> for Failure {
    fn from(what: String) -> Self {
        Failure { why: Why::Other, asks: true, what }
    }
}

impl From<&str> for Failure {
    fn from(what: &str) -> Self {
        what.to_string().into()
    }
}

impl Failure {
    fn without_a_password(self) -> Failure {
        let why = if self.why == Why::NotAllowed { Why::NotAllowed } else { Why::Other };
        Failure { why, asks: false, ..self }
    }
}

/// How long things may take.
struct Patience {
    /// A network that is not in the list is looked for once more.
    scan: Duration,
    /// As `nmcli` waits, for each of the two connections.
    connect: Duration,
    /// All of it, whatever does not answer.
    whole: Duration,
}

const PATIENCE: Patience =
    Patience { scan: Duration::from_secs(10), connect: Duration::from_secs(90), whole: Duration::from_secs(300) };

/// For what is known without asking the network, all of it: each is a click with nothing to show yet.
const LOOK: Duration = if cfg!(test) { Duration::from_secs(1) } else { Duration::from_secs(10) };
/// For the answer to one call.
const ANSWER: Duration = if cfg!(test) { Duration::from_secs(2) } else { Duration::from_secs(30) };
/// The same, where a polkit dialog may be waiting for somebody.
const ALLOWED: Duration = if cfg!(test) { Duration::from_secs(3) } else { Duration::from_secs(120) };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Security {
    /// In the clear.
    Open,
    Wep,
    /// The `key-mgmt` for it.
    Personal(&'static str),
    Enterprise,
    /// Encrypted without a password (OWE), or in a way not known here.
    Other,
}

impl Security {
    fn of(flags: u32, wpa: u32, rsn: u32) -> Security {
        let ways = wpa | rsn;
        if ways & PSK != 0 {
            // NetworkManager uses WPA3 too with this one, where the network has both.
            Security::Personal("wpa-psk")
        } else if ways & SAE != 0 {
            Security::Personal("sae")
        } else if ways & ENTERPRISE != 0 {
            Security::Enterprise
        } else if ways == 0 && flags & PRIVACY != 0 {
            Security::Wep
        } else if ways == 0 {
            Security::Open
        } else {
            Security::Other
        }
    }

    fn takes_a_password(self) -> bool {
        matches!(self, Security::Wep | Security::Personal(_))
    }
}

struct Network {
    device: OwnedObjectPath,
    access_point: OwnedObjectPath,
    ssid: Vec<u8>,
    security: Security,
}

/// Connects to `ssid` with `password`, which is saved once the network is up. If it does not come
/// up, the profile already saved for it is as it was, and none is left of the attempt.
pub async fn connect(ssid: &str, password: &str) -> Result<(), Failure> {
    let conn = timeout(ANSWER, zbus::Connection::system())
        .await
        .map_err(|_| Failure::from("the system bus does not answer"))?
        .map_err(|e| Failure::from(format!("no system bus: {e}")))?;
    connect_on(&conn, ssid, password, &PATIENCE).await
}

/// Connects to `ssid` with what is saved for it, or to an open one, which is then saved. `None` when it
/// is neither, or not in the list: that is left to `nmcli`, which says less of what goes wrong.
pub async fn connect_without_password(ssid: &str) -> Option<Result<(), Failure>> {
    let conn = timeout(ANSWER, zbus::Connection::system()).await.ok()?.ok()?;
    connect_without_password_on(&conn, ssid, &PATIENCE).await
}

async fn connect_without_password_on(
    conn: &zbus::Connection,
    ssid: &str,
    patience: &Patience,
) -> Option<Result<(), Failure>> {
    let look = async {
        let devices = wifi_devices(conn).await.ok()?;
        let network = find(conn, &devices, ssid).await?;
        let saved = last_used(conn, &network, |_| true).await.map(|(profile, _)| profile);
        // One that its device cannot use, or that cannot be read, is not to be saved twice.
        let new = network.security == Security::Open && matches!(is_known(conn, &network.ssid).await, Ok(false));
        (saved.is_some() || new).then_some((network, saved))
    };
    let Ok(found) = timeout(LOOK, look).await else {
        // Nor would it answer `nmcli`, and no password helps.
        return Some(Err(Failure::from("NetworkManager does not answer").without_a_password()));
    };
    let (mut network, saved) = found?;
    let takes_a_password = network.security.takes_a_password();
    let up = async {
        let mut states = state_changes(conn).await?;
        let Some(profile) = saved else {
            let trial = try_out(conn, &mut states, new_profile(&network, ""), &network, "", patience.connect).await?;
            keep(conn, &trial, "").await;
            return Ok(());
        };
        // The profile knows better which one it is for.
        network.access_point = OwnedObjectPath::try_from("/").map_err(|e| Failure::from(e.to_string()))?;
        activate(conn, &mut states, &profile, &network, patience.connect).await
    };
    let ended = timeout(patience.whole, up).await.unwrap_or_else(|_| Err("NetworkManager took too long".into()));
    Some(ended.map_err(|e| if takes_a_password { e } else { e.without_a_password() }))
}

/// `what` went wrong with `ssid` in `nmcli`.
pub async fn nmcli_failed(ssid: &str, what: String) -> Failure {
    let failure = Failure::from(what);
    match timeout(ANSWER, zbus::Connection::system()).await {
        Ok(Ok(conn)) if has_no_password_on(&conn, ssid).await => failure.without_a_password(),
        _ => failure,
    }
}

/// Only what is in the list is known to have none.
async fn has_no_password_on(conn: &zbus::Connection, ssid: &str) -> bool {
    let look = async {
        let devices = wifi_devices(conn).await.ok()?;
        find(conn, &devices, ssid).await
    };
    matches!(timeout(LOOK, look).await, Ok(Some(network)) if !network.security.takes_a_password())
}

/// Whether `ssid` takes a password and nothing is saved for it: there is nothing to try before asking.
/// `nmcli` tries all the same, and leaves a profile without a password behind.
pub async fn needs_password(ssid: &str) -> bool {
    match timeout(ANSWER, zbus::Connection::system()).await {
        Ok(Ok(conn)) => timeout(LOOK, needs_password_on(&conn, ssid)).await.unwrap_or(false),
        _ => false,
    }
}

async fn needs_password_on(conn: &zbus::Connection, ssid: &str) -> bool {
    let Ok(devices) = wifi_devices(conn).await else { return false };
    match find(conn, &devices, ssid).await {
        // A saved one that cannot be read is still a saved one.
        Some(network) if network.security.takes_a_password() => !is_known(conn, &network.ssid).await.unwrap_or(true),
        _ => false,
    }
}

/// Whether there is a profile of any kind for `ssid`, an attempt's aside. Not only one that takes the
/// password, as in [`saved_profile`]: `nmcli` connects with the others too.
async fn is_known(conn: &zbus::Connection, ssid: &[u8]) -> Result<bool, Failure> {
    let profiles: Vec<OwnedObjectPath> = call(conn, SETTINGS_PATH, SETTINGS, "ListConnections", &(), "").await?;
    for profile in profiles {
        if property::<u32>(conn, profile.as_str(), PROFILE, "Flags").await.unwrap_or(0) & VOLATILE != 0 {
            continue;
        }
        let settings: Settings = call(conn, profile.as_str(), PROFILE, "GetSettings", &(), "").await?;
        if setting::<Vec<u8>>(&settings, "802-11-wireless", "ssid").as_deref() == Some(ssid) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Left halfway, by the deadline or by the program, it leaves a volatile profile at most.
async fn connect_on(conn: &zbus::Connection, ssid: &str, password: &str, patience: &Patience) -> Result<(), Failure> {
    timeout(patience.whole, attempt(conn, ssid, password, patience))
        .await
        .unwrap_or_else(|_| Err("NetworkManager took too long".into()))
}

async fn attempt(conn: &zbus::Connection, ssid: &str, password: &str, patience: &Patience) -> Result<(), Failure> {
    let network = look_for(conn, ssid, patience.scan).await?;
    match network.security {
        Security::Enterprise => return Err("an enterprise network (802.1X) needs more than a password".into()),
        Security::Open | Security::Other => return Err("the network takes no password".into()),
        Security::Wep | Security::Personal(_) => {}
    }

    // Before anything is asked for: the end of a quick one is not missed.
    let mut states = state_changes(conn).await?;
    let saved = saved_profile(conn, &network).await.map(|(profile, mut settings)| {
        set_password(settings.entry(SECURITY.into()).or_default(), network.security, password);
        (profile, settings)
    });
    let trial = match &saved {
        Some((_, settings)) => trial_of(settings),
        None => new_profile(&network, password),
    };
    let trial = try_out(conn, &mut states, trial, &network, password, patience.connect).await?;

    let Some((profile, settings)) = saved else {
        keep(conn, &trial, password).await;
        return Ok(());
    };
    if let Err(e) = update(conn, &profile, settings, TO_DISK, password).await {
        log::warn!("wifi: the password is not saved: {e}");
        return Ok(());
    }
    // Over to the saved one, and the other is gone. The password is good and saved by now: what goes
    // wrong here is not its fault, and NetworkManager connects a saved network by itself.
    if let Err(e) = activate(conn, &mut states, &profile, &network, patience.connect).await {
        log::warn!("wifi: the password is saved, the network is not up yet: {e}");
    }
    Ok(())
}

/// Connects with `trial`, a profile that is gone if it does not come up.
async fn try_out(
    conn: &zbus::Connection,
    states: &mut zbus::MessageStream,
    trial: Settings,
    network: &Network,
    password: &str,
    patience: Duration,
) -> Result<OwnedObjectPath, Failure> {
    let options = HashMap::from([("persist", Value::from("volatile"))]);
    let args = (trial, &network.device, &network.access_point, options);
    let (trial, active, _): (OwnedObjectPath, OwnedObjectPath, HashMap<String, OwnedValue>) =
        call(conn, NM_PATH, NM, "AddAndActivateConnection2", &args, password).await?;
    if let Err(e) = connected(conn, states, &active, &network.device, Instant::now() + patience).await {
        // One that took too long is still at it; one that is over is mostly gone already.
        let _ = call::<_, ()>(conn, trial.as_str(), PROFILE, "Delete", &(), password).await;
        return Err(e);
    }
    Ok(trial)
}

/// On disk it is volatile no more. The network is up, saved or not.
async fn keep(conn: &zbus::Connection, trial: &OwnedObjectPath, password: &str) {
    // No settings: the ones it has.
    if let Err(e) = update(conn, trial, Settings::new(), TO_DISK, password).await {
        log::warn!("wifi: the network is not saved: {e}");
    }
}

async fn activate(
    conn: &zbus::Connection,
    states: &mut zbus::MessageStream,
    profile: &OwnedObjectPath,
    network: &Network,
    patience: Duration,
) -> Result<(), Failure> {
    let args = (profile, &network.device, &network.access_point);
    let active: OwnedObjectPath = call(conn, NM_PATH, NM, "ActivateConnection", &args, "").await?;
    connected(conn, states, &active, &network.device, Instant::now() + patience).await
}

/// A profile as the saved one, to try the password with: another to NetworkManager, that does not
/// connect by itself.
fn trial_of(saved: &Settings) -> Settings {
    let mut trial = copy_of(saved);
    let connection = trial.entry("connection".into()).or_default();
    connection.remove("uuid");
    connection.remove("timestamp");
    connection.insert("autoconnect".into(), owned(false));
    trial
}

async fn update(
    conn: &zbus::Connection,
    profile: &OwnedObjectPath,
    settings: Settings,
    flags: u32,
    password: &str,
) -> Result<(), Failure> {
    let nothing: HashMap<&str, Value<'_>> = HashMap::new();
    let args = (settings, flags, nothing);
    let _: HashMap<String, OwnedValue> =
        call(conn, profile.as_str(), PROFILE, "Update2", &args, password).await?;
    Ok(())
}

/// The access point of `ssid` to connect to, looked for again when none is known.
async fn look_for(conn: &zbus::Connection, ssid: &str, patience: Duration) -> Result<Network, Failure> {
    let deadline = Instant::now() + patience;
    let mut asked = false;
    loop {
        let devices = wifi_devices(conn).await?;
        if let Some(network) = find(conn, &devices, ssid).await {
            return Ok(network);
        }
        if !asked {
            asked = true;
            for device in &devices {
                // Refused when it has just looked: what it found then is already in the list.
                let nothing: HashMap<&str, Value<'_>> = HashMap::new();
                let _ = call::<_, ()>(conn, device.as_str(), WIRELESS, "RequestScan", &(nothing,), "").await;
            }
        }
        if devices.is_empty() || Instant::now() >= deadline {
            return Err("the network is not in range".into());
        }
        sleep(Duration::from_millis(500)).await;
    }
}

async fn wifi_devices(conn: &zbus::Connection) -> Result<Vec<OwnedObjectPath>, Failure> {
    let all: Vec<OwnedObjectPath> = call(conn, NM_PATH, NM, "GetDevices", &(), "").await?;
    let mut wifi = Vec::new();
    for device in all {
        if property::<u32>(conn, device.as_str(), DEVICE, "DeviceType").await == Some(TYPE_WIFI) {
            wifi.push(device);
        }
    }
    Ok(wifi)
}

/// The strongest access point of `ssid`, one that takes a password before any other.
async fn find(conn: &zbus::Connection, devices: &[OwnedObjectPath], ssid: &str) -> Option<Network> {
    let mut best: Option<((bool, u8), Network)> = None;
    for device in devices {
        let points: Result<Vec<OwnedObjectPath>, _> =
            call(conn, device.as_str(), WIRELESS, "GetAllAccessPoints", &(), "").await;
        for access_point in points.unwrap_or_default() {
            let path = access_point.as_str();
            let bytes = property::<Vec<u8>>(conn, path, ACCESS_POINT, "Ssid").await.unwrap_or_default();
            // As the lists show it.
            if bytes.is_empty() || String::from_utf8_lossy(&bytes).trim_matches('\0') != ssid {
                continue;
            }
            let mut flags = [0u32; 3];
            for (flag, name) in flags.iter_mut().zip(["Flags", "WpaFlags", "RsnFlags"]) {
                *flag = property(conn, path, ACCESS_POINT, name).await.unwrap_or(0);
            }
            let security = Security::of(flags[0], flags[1], flags[2]);
            let strength = property(conn, path, ACCESS_POINT, "Strength").await.unwrap_or(0u8);
            let rank = (security.takes_a_password(), strength);
            if best.as_ref().is_none_or(|(old, _)| rank > *old) {
                best = Some((rank, Network { device: device.clone(), access_point, ssid: bytes, security }));
            }
        }
    }
    best.map(|(_, network)| network)
}

/// The profile for that network which takes a password as it does, without it.
async fn saved_profile(conn: &zbus::Connection, network: &Network) -> Option<(OwnedObjectPath, Settings)> {
    let same = |key_mgmt: Option<&str>| match network.security {
        Security::Personal(_) => matches!(key_mgmt, Some("wpa-psk" | "sae")),
        Security::Wep => key_mgmt == Some("none"),
        Security::Open | Security::Enterprise | Security::Other => false,
    };
    last_used(conn, network, same).await
}

/// The profile for that network which its device can use, the last one used first, of those whose
/// `key-mgmt` will do.
async fn last_used(
    conn: &zbus::Connection,
    network: &Network,
    will_do: impl Fn(Option<&str>) -> bool,
) -> Option<(OwnedObjectPath, Settings)> {
    let usable: Vec<OwnedObjectPath> =
        property(conn, network.device.as_str(), DEVICE, "AvailableConnections").await.unwrap_or_default();
    let mut best: Option<(u64, OwnedObjectPath, Settings)> = None;
    for profile in usable {
        // Another attempt's.
        if property::<u32>(conn, profile.as_str(), PROFILE, "Flags").await.unwrap_or(0) & VOLATILE != 0 {
            continue;
        }
        let Ok(settings) = call::<_, Settings>(conn, profile.as_str(), PROFILE, "GetSettings", &(), "").await else {
            continue;
        };
        if setting::<Vec<u8>>(&settings, "802-11-wireless", "ssid").as_ref() != Some(&network.ssid) {
            continue;
        }
        let key_mgmt: Option<String> = setting(&settings, SECURITY, "key-mgmt");
        let used = setting(&settings, "connection", "timestamp").unwrap_or(0u64);
        if will_do(key_mgmt.as_deref()) && best.as_ref().is_none_or(|(old, ..)| used > *old) {
            best = Some((used, profile, settings));
        }
    }
    best.map(|(_, profile, settings)| (profile, settings))
}

/// What is left out NetworkManager fills in for the access point, the name of the profile too.
fn new_profile(network: &Network, password: &str) -> Settings {
    let mut profile = HashMap::from([
        ("connection".into(), HashMap::from([("type".into(), owned("802-11-wireless"))])),
        ("802-11-wireless".into(), HashMap::from([("ssid".into(), owned(network.ssid.clone()))])),
    ]);
    if network.security.takes_a_password() {
        let mut security = HashMap::new();
        let key_mgmt = if let Security::Personal(way) = network.security { way } else { "none" };
        security.insert("key-mgmt".into(), owned(key_mgmt));
        set_password(&mut security, network.security, password);
        profile.insert(SECURITY.into(), security);
    }
    profile
}

/// NetworkManager keeps the password itself: nothing here could answer it later for one left to an
/// agent, or not saved at all.
fn set_password(security: &mut HashMap<String, OwnedValue>, kind: Security, password: &str) {
    if kind == Security::Wep {
        // `NM_WEP_KEY_TYPE_KEY` for a key in hex or ASCII, `_PASSPHRASE` for anything else.
        let key_type = if matches!(password.len(), 5 | 10 | 13 | 26) { 1u32 } else { 2 };
        security.insert("wep-key0".into(), owned(password));
        security.insert("wep-key-type".into(), owned(key_type));
        security.insert("wep-tx-keyidx".into(), owned(0u32));
        security.remove("wep-key-flags");
    } else {
        security.insert("psk".into(), owned(password));
        security.remove("psk-flags");
    }
}

fn owned<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    value.into().try_into().expect("no file descriptor in it")
}

fn copy_of(settings: &Settings) -> Settings {
    let values = |group: &HashMap<String, OwnedValue>| {
        group.iter().filter_map(|(k, v)| Some((k.clone(), v.try_clone().ok()?))).collect()
    };
    settings.iter().map(|(name, group)| (name.clone(), values(group))).collect()
}

fn setting<T: TryFrom<OwnedValue>>(settings: &Settings, group: &str, key: &str) -> Option<T> {
    T::try_from(settings.get(group)?.get(key)?.try_clone().ok()?).ok()
}

/// Those of connections and of devices, in the order they come.
async fn state_changes(conn: &zbus::Connection) -> Result<zbus::MessageStream, Failure> {
    let rule = || {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .member("StateChanged")?;
        // Nobody else's on the system bus. The tests have no bus, and no names.
        Ok::<_, zbus::Error>(if conn.is_bus() { rule.sender(NM)?.build() } else { rule.build() })
    };
    let rule = rule().map_err(|e: zbus::Error| Failure::from(e.to_string()))?;
    zbus::MessageStream::for_match_rule(rule, conn, Some(64)).await.map_err(|e| e.to_string().into())
}

/// Waits for `active` to be up, or to be over. On the way its device says whether it is the password.
async fn connected(
    conn: &zbus::Connection,
    states: &mut zbus::MessageStream,
    active: &OwnedObjectPath,
    device: &OwnedObjectPath,
    deadline: Instant,
) -> Result<(), Failure> {
    // It may have got there before this knew its name; one that is over is not there to be read.
    match property::<u32>(conn, active.as_str(), ACTIVE, "State").await {
        Some(ACTIVATED) => return Ok(()),
        Some(state) if state < DEACTIVATING => {}
        _ => return Err("the connection did not come up".into()),
    }
    let mut turned_down = false;
    loop {
        let message = match timeout_at(deadline, states.next()).await {
            Err(_) => return Err("the connection took too long".into()),
            Ok(None) => return Err("NetworkManager is gone".into()),
            Ok(Some(Err(_))) => continue,
            Ok(Some(Ok(message))) => message,
        };
        let header = message.header();
        let (path, interface) = (header.path().map(|p| p.as_str()), header.interface().map(|i| i.as_str()));
        if (path, interface) == (Some(device.as_str()), Some(DEVICE)) {
            match message.body().deserialize::<(u32, u32, u32)>() {
                Ok((NEED_AUTH, _, reason)) => turned_down = reason == TURNED_DOWN,
                // It tries again.
                Ok((PREPARE | CONFIG, ..)) => turned_down = false,
                _ => {}
            }
        }
        if (path, interface) != (Some(active.as_str()), Some(ACTIVE)) {
            continue;
        }
        match message.body().deserialize::<(u32, u32)>() {
            Ok((ACTIVATED, _)) => return Ok(()),
            Ok((state, reason)) if state >= DEACTIVATING => {
                let what = format!("the connection did not come up (NetworkManager's reason {reason})");
                let why = if turned_down { Why::WrongPassword } else { Why::Other };
                return Err(Failure { why, ..what.into() });
            }
            _ => {}
        }
    }
}

/// One call to NetworkManager. `password` is what must not be in the error, whatever it answers.
async fn call<A, R>(
    conn: &zbus::Connection,
    path: &str,
    interface: &str,
    method: &str,
    args: &A,
    password: &str,
) -> Result<R, Failure>
where
    A: serde::Serialize + DynamicType,
    R: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    let failed = |e: zbus::Error| {
        let denied = matches!(&e, zbus::Error::MethodError(name, ..) if DENIED.contains(&name.as_str()));
        let mut what = format!("{method}: {e}");
        if !password.is_empty() && what.contains(password) {
            what = format!("{method} failed");
        }
        let failure = Failure::from(what);
        if denied { Failure { why: Why::NotAllowed, ..failure }.without_a_password() } else { failure }
    };
    let patience = match method {
        "AddAndActivateConnection2" | "ActivateConnection" | "Update2" => ALLOWED,
        _ => ANSWER,
    };
    let answer = timeout(patience, conn.call_method(Some(NM), path, Some(interface), method, args)).await;
    let reply = answer.map_err(|_| Failure::from(format!("{method}: NetworkManager does not answer")))?.map_err(failed)?;
    reply.body().deserialize::<R>().map_err(failed)
}

async fn property<T: TryFrom<OwnedValue>>(conn: &zbus::Connection, path: &str, interface: &str, name: &str) -> Option<T> {
    let value: OwnedValue = call(conn, path, PROPERTIES, "Get", &(interface, name), "").await.ok()?;
    T::try_from(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use zbus::interface;
    use zbus::object_server::SignalEmitter;

    const GOOD: &str = "right-password-f96";
    const BAD: &str = "wrong-password-f96";
    const OLD: &str = "old-password-f96";
    const DEV: &str = "/org/freedesktop/NetworkManager/Devices/3";
    const CABLE: &str = "/org/freedesktop/NetworkManager/Devices/2";
    const AP: &str = "/org/freedesktop/NetworkManager/AccessPoint/7";
    const SAVED: &str = "/org/freedesktop/NetworkManager/Settings/5";
    const NEW: &str = "/org/freedesktop/NetworkManager/Settings/9";
    const UP: &str = "/org/freedesktop/NetworkManager/ActiveConnection/4";

    fn path(p: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(p).unwrap()
    }

    /// Everything logged by the tests of this crate, whatever its level.
    struct Log(Mutex<Vec<String>>);

    static LOG: Log = Log(Mutex::new(Vec::new()));

    impl log::Log for Log {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &log::Record<'_>) {
            self.0.lock().unwrap().push(record.args().to_string());
        }
        fn flush(&self) {}
    }

    /// What NetworkManager was asked for, and what it has.
    #[derive(Default)]
    struct World {
        /// The calls that change something, in order.
        calls: Vec<String>,
        /// The profile given with the last of them that takes one.
        given: Option<Settings>,
        saved: Option<Settings>,
        /// What a profile was left with on disk.
        on_disk: Option<Settings>,
        /// `(Flags, WpaFlags, RsnFlags)` of the access point.
        security: (u32, u32, u32),
        /// Not in the list until a scan.
        hidden_until_scan: bool,
        never_ends: bool,
        /// The saved one does not connect, whatever its password.
        saved_fails: bool,
        /// It does not say what is in a profile.
        unreadable: bool,
        /// It takes calls and answers none.
        mute: bool,
        /// The profile of an attempt that nobody ended.
        left: bool,
        /// It takes nothing from this user.
        denied: bool,
        /// The access point does not answer the device in time.
        far: bool,
        /// It answers with the password in the error.
        blabs: bool,
        state: u32,
    }

    type Shared = Arc<Mutex<World>>;

    #[derive(zbus::DBusError, Debug)]
    #[zbus(prefix = "org.freedesktop.NetworkManager")]
    enum Refused {
        #[zbus(error)]
        ZBus(zbus::Error),
        Failed(String),
        PermissionDenied(String),
    }

    fn not_allowed() -> Refused {
        Refused::PermissionDenied("Not authorized to control networking.".into())
    }

    struct Manager(Shared);
    struct Profiles(Shared);
    struct Device(Shared, u32);
    struct Wireless(Shared);
    struct AccessPoint(Shared);
    struct Profile(Shared, &'static str);
    struct Active(Shared);

    fn password_of(settings: &Settings) -> String {
        setting(settings, SECURITY, "psk").or_else(|| setting(settings, SECURITY, "wep-key0")).unwrap_or_default()
    }

    impl Manager {
        /// The connection starts now and ends in a moment, as the password says.
        fn start(&self, good: bool, emitter: &SignalEmitter<'_>) {
            let world = self.0.clone();
            world.lock().unwrap().state = 1;
            if world.lock().unwrap().never_ends {
                return;
            }
            let conn = emitter.connection().clone();
            tokio::spawn(async move {
                sleep(Duration::from_millis(30)).await;
                let end = if good { (2u32, 1u32) } else { (4, 3) };
                world.lock().unwrap().state = end.0;
                // Another connection's end is not this one's.
                let other = "/org/freedesktop/NetworkManager/ActiveConnection/1";
                conn.emit_signal(None::<&str>, other, ACTIVE, "StateChanged", &(6 - end.0, 0u32)).await.unwrap();
                if !good {
                    // As NetworkManager does: a wrong password, and what may not be one.
                    let why = if world.lock().unwrap().far { 0u32 } else { TURNED_DOWN };
                    let device = [(PREPARE, 30u32, 0u32), (CONFIG, PREPARE, 0), (NEED_AUTH, CONFIG, why), (120, NEED_AUTH, 7)];
                    // Another device's password is not this one's.
                    conn.emit_signal(None::<&str>, CABLE, DEVICE, "StateChanged", &(NEED_AUTH, CONFIG, TURNED_DOWN)).await.unwrap();
                    for change in device {
                        conn.emit_signal(None::<&str>, DEV, DEVICE, "StateChanged", &change).await.unwrap();
                    }
                }
                conn.emit_signal(None::<&str>, UP, ACTIVE, "StateChanged", &end).await.unwrap();
            });
        }
    }

    #[interface(name = "org.freedesktop.NetworkManager")]
    impl Manager {
        async fn get_devices(&self) -> Vec<OwnedObjectPath> {
            let mute = self.0.lock().unwrap().mute;
            if mute {
                std::future::pending::<()>().await;
            }
            vec![path(CABLE), path(DEV)]
        }

        fn activate_connection(
            &self,
            profile: OwnedObjectPath,
            device: OwnedObjectPath,
            point: OwnedObjectPath,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) -> Result<OwnedObjectPath, Refused> {
            assert_eq!((profile.as_str(), device.as_str()), (SAVED, DEV));
            assert!([AP, "/"].contains(&point.as_str()), "{point:?}");
            let good = {
                let mut world = self.0.lock().unwrap();
                world.calls.push("activate saved".into());
                if world.denied {
                    return Err(not_allowed());
                }
                let saved = world.saved.as_ref().unwrap();
                !world.saved_fails && (password_of(saved) == GOOD || !saved.contains_key(SECURITY))
            };
            self.start(good, &emitter);
            Ok(path(UP))
        }

        fn add_and_activate_connection2(
            &self,
            profile: Settings,
            device: OwnedObjectPath,
            point: OwnedObjectPath,
            options: HashMap<String, OwnedValue>,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) -> Result<(OwnedObjectPath, OwnedObjectPath, HashMap<String, OwnedValue>), Refused> {
            assert_eq!((device.as_str(), point.as_str()), (DEV, AP));
            {
                let mut world = self.0.lock().unwrap();
                world.calls.push("add".into());
                assert_eq!(options.get("persist").map(|v| v.to_string()).as_deref(), Some("\"volatile\""));
                // NetworkManager refuses a second profile with the same one.
                assert!(setting::<String>(&profile, "connection", "uuid").is_none());
                world.given = Some(copy_of(&profile));
                if world.blabs {
                    return Err(Refused::Failed(format!("bad psk '{BAD}'")));
                }
                if world.denied {
                    return Err(not_allowed());
                }
            }
            let far = self.0.lock().unwrap().far;
            let open = !profile.contains_key(SECURITY);
            self.start(if open { !far } else { password_of(&profile) == GOOD }, &emitter);
            Ok((path(NEW), path(UP), HashMap::new()))
        }
    }

    #[interface(name = "org.freedesktop.NetworkManager.Settings")]
    impl Profiles {
        fn list_connections(&self) -> Vec<OwnedObjectPath> {
            let world = self.0.lock().unwrap();
            let left = world.left.then(|| path(NEW));
            left.into_iter().chain(world.saved.iter().map(|_| path(SAVED))).collect()
        }
    }

    #[interface(name = "org.freedesktop.NetworkManager.Device")]
    impl Device {
        #[zbus(property)]
        fn device_type(&self) -> u32 {
            self.1
        }

        #[zbus(property)]
        fn available_connections(&self) -> Vec<OwnedObjectPath> {
            let world = self.0.lock().unwrap();
            // The one left is the last one used.
            let left = world.left.then(|| path(NEW));
            left.into_iter().chain(world.saved.iter().map(|_| path(SAVED))).collect()
        }
    }

    #[interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
    impl Wireless {
        fn get_all_access_points(&self) -> Vec<OwnedObjectPath> {
            if self.0.lock().unwrap().hidden_until_scan { vec![] } else { vec![path(AP)] }
        }

        fn request_scan(&self, _options: HashMap<String, OwnedValue>) {
            let mut world = self.0.lock().unwrap();
            world.calls.push("scan".into());
            world.hidden_until_scan = false;
        }
    }

    #[interface(name = "org.freedesktop.NetworkManager.AccessPoint")]
    impl AccessPoint {
        #[zbus(property)]
        fn ssid(&self) -> Vec<u8> {
            b"Home".to_vec()
        }

        #[zbus(property)]
        fn flags(&self) -> u32 {
            self.0.lock().unwrap().security.0
        }

        #[zbus(property)]
        fn wpa_flags(&self) -> u32 {
            self.0.lock().unwrap().security.1
        }

        #[zbus(property)]
        fn rsn_flags(&self) -> u32 {
            self.0.lock().unwrap().security.2
        }

        #[zbus(property)]
        fn strength(&self) -> u8 {
            70
        }
    }

    #[interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
    impl Profile {
        #[zbus(property)]
        fn flags(&self) -> u32 {
            if self.1 == "new" { VOLATILE } else { 0 }
        }

        fn get_settings(&self) -> zbus::fdo::Result<Settings> {
            let world = self.0.lock().unwrap();
            if world.unreadable {
                return Err(zbus::fdo::Error::Failed("no".into()));
            }
            let mut settings = copy_of(world.saved.as_ref().unwrap());
            // As NetworkManager does.
            if let Some(security) = settings.get_mut(SECURITY) {
                security.remove("psk");
            }
            if self.1 == "new" {
                settings.get_mut("connection").unwrap().insert("timestamp".into(), owned(9u64));
            }
            Ok(settings)
        }

        fn update2(
            &self,
            settings: Settings,
            flags: u32,
            _args: HashMap<String, OwnedValue>,
        ) -> HashMap<String, OwnedValue> {
            let mut world = self.0.lock().unwrap();
            assert_eq!(flags, TO_DISK);
            world.calls.push(format!("keep {}", self.1));
            let kept = if settings.is_empty() { copy_of(world.given.as_ref().unwrap()) } else { settings };
            if self.1 == "saved" {
                world.saved = Some(copy_of(&kept));
            }
            world.on_disk = Some(kept);
            HashMap::new()
        }

        fn delete(&self) {
            self.0.lock().unwrap().calls.push(format!("delete {}", self.1));
        }
    }

    #[interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
    impl Active {
        #[zbus(property)]
        fn state(&self) -> u32 {
            self.0.lock().unwrap().state
        }
    }

    fn saved(key_mgmt: &str) -> Settings {
        HashMap::from([
            (
                "connection".into(),
                HashMap::from([
                    ("id".into(), owned("Home")),
                    ("uuid".into(), owned("5a5a5a5a-0000-4000-8000-000000000005")),
                    ("type".into(), owned("802-11-wireless")),
                ]),
            ),
            ("802-11-wireless".into(), HashMap::from([("ssid".into(), owned(b"Home".to_vec()))])),
            (
                SECURITY.into(),
                HashMap::from([
                    ("key-mgmt".into(), owned(key_mgmt)),
                    ("psk".into(), owned(OLD)),
                    ("psk-flags".into(), owned(1u32)),
                ]),
            ),
        ])
    }

    const WPA2: (u32, u32, u32) = (1, 0, PSK | 0x88);

    /// A NetworkManager of its own at the other end of a socket pair: no bus, no network and no
    /// session of this machine.
    async fn attempt(world: World, password: &str) -> (Result<(), Failure>, World) {
        attempt_for(world, password, Duration::from_secs(60)).await
    }

    async fn talk_to(world: &Shared) -> (zbus::Connection, zbus::Connection) {
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let w = || world.clone();
        let server = zbus::connection::Builder::unix_stream(a)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at(NM_PATH, Manager(w()))
            .and_then(|s| s.serve_at(SETTINGS_PATH, Profiles(w())))
            .and_then(|s| s.serve_at(CABLE, Device(w(), 1)))
            .and_then(|s| s.serve_at(DEV, Device(w(), 2)))
            .and_then(|s| s.serve_at(DEV, Wireless(w())))
            .and_then(|s| s.serve_at(AP, AccessPoint(w())))
            .and_then(|s| s.serve_at(SAVED, Profile(w(), "saved")))
            .and_then(|s| s.serve_at(NEW, Profile(w(), "new")))
            .and_then(|s| s.serve_at(UP, Active(w())))
            .unwrap();
        let client = zbus::connection::Builder::unix_stream(b).p2p();
        tokio::try_join!(server.build(), client.build()).unwrap()
    }

    /// The program is gone after `whole`.
    async fn attempt_for(world: World, password: &str, whole: Duration) -> (Result<(), Failure>, World) {
        let _ = log::set_logger(&LOG).map(|()| log::set_max_level(log::LevelFilter::Trace));
        let world: Shared = Arc::new(Mutex::new(world));
        let (_server, client) = talk_to(&world).await;
        let patience = Patience { scan: Duration::from_secs(2), connect: Duration::from_secs(1), whole };
        let ended = connect_on(&client, "Home", password, &patience).await;
        if let Err(e) = &ended {
            assert!(!e.to_string().contains(password), "the password is in the error: {e}");
        }
        let log = LOG.0.lock().unwrap().join("\n");
        for secret in [GOOD, BAD, OLD] {
            assert!(!log.contains(secret), "a password is in the log");
        }
        let world = std::mem::take(&mut *world.lock().unwrap());
        (ended, world)
    }

    fn given(world: &World, key: &str) -> Option<String> {
        setting(world.given.as_ref()?, SECURITY, key)
    }

    #[tokio::test]
    async fn a_new_network_gets_a_profile_saved_once_it_is_up() {
        let (ended, world) = attempt(World { security: WPA2, ..World::default() }, GOOD).await;
        assert_eq!(ended, Ok(()));
        assert_eq!(world.calls, ["add", "keep new"]);
        assert_eq!(given(&world, "psk").as_deref(), Some(GOOD));
        assert_eq!(given(&world, "key-mgmt").as_deref(), Some("wpa-psk"));
        let ssid: Option<Vec<u8>> = setting(world.given.as_ref().unwrap(), "802-11-wireless", "ssid");
        assert_eq!(ssid.as_deref(), Some(&b"Home"[..]));
    }

    #[tokio::test]
    async fn a_new_network_with_a_wrong_password_leaves_no_profile() {
        let (ended, world) = attempt(World { security: WPA2, ..World::default() }, BAD).await;
        assert!(ended.is_err());
        assert_eq!(world.calls, ["add", "delete new"]);
        // Nor does one that never gets there.
        let (ended, world) = attempt(World { security: WPA2, never_ends: true, ..World::default() }, GOOD).await;
        assert!(ended.is_err());
        assert_eq!(world.calls, ["add", "delete new"]);
    }

    #[tokio::test]
    async fn a_saved_network_keeps_its_password_until_the_new_one_connects() {
        for (password, connects) in [(GOOD, true), (BAD, false)] {
            let world = World { security: WPA2, saved: Some(saved("wpa-psk")), ..World::default() };
            let (ended, world) = attempt(world, password).await;
            assert_eq!(ended.is_ok(), connects, "{ended:?}");
            if !connects {
                assert_eq!(world.calls, ["add", "delete new"]);
                assert!(world.on_disk.is_none());
                assert_eq!(password_of(world.saved.as_ref().unwrap()), OLD);
                continue;
            }
            assert_eq!(world.calls, ["add", "keep saved", "activate saved"]);
            let on_disk = world.on_disk.as_ref().unwrap();
            assert_eq!(password_of(on_disk), GOOD);
            // It is kept by NetworkManager, not asked of an agent that is not there.
            assert_eq!(setting::<u32>(on_disk, SECURITY, "psk-flags"), None);
            // The rest of the profile as it was.
            assert_eq!(setting::<String>(on_disk, "connection", "id").as_deref(), Some("Home"));
            assert!(setting::<String>(on_disk, "connection", "uuid").is_some());
            assert_eq!(setting::<bool>(on_disk, "connection", "autoconnect"), None);
            // The one it was tried with does not connect by itself.
            assert_eq!(setting::<bool>(world.given.as_ref().unwrap(), "connection", "autoconnect"), Some(false));
        }
    }

    #[tokio::test]
    async fn a_saved_password_is_not_wrong_when_the_network_falls_after_it() {
        let world = World { security: WPA2, saved: Some(saved("wpa-psk")), saved_fails: true, ..World::default() };
        let (ended, world) = attempt(world, GOOD).await;
        assert_eq!(ended, Ok(()));
        assert_eq!(world.calls, ["add", "keep saved", "activate saved"]);
        assert_eq!(password_of(world.on_disk.as_ref().unwrap()), GOOD);
    }

    #[tokio::test]
    async fn an_attempt_cut_short_leaves_the_saved_password() {
        let world = World { security: WPA2, saved: Some(saved("wpa-psk")), never_ends: true, ..World::default() };
        let (ended, world) = attempt_for(world, BAD, Duration::from_millis(700)).await;
        assert!(ended.is_err());
        // Nothing was asked for but the attempt, whose profile is a volatile one.
        assert_eq!(world.calls, ["add"]);
        assert_eq!(password_of(world.saved.as_ref().unwrap()), OLD);

        // Its profile still there, the next one does not take it for the saved one.
        for (password, kept) in [(BAD, OLD), (GOOD, GOOD)] {
            let world = World { security: WPA2, saved: Some(saved("wpa-psk")), left: true, ..World::default() };
            let (_, world) = attempt(world, password).await;
            assert_eq!(password_of(world.saved.as_ref().unwrap()), kept);
        }
        let world = World { security: WPA2, saved: Some(saved("wpa-psk")), left: true, ..World::default() };
        assert_eq!(attempt(world, GOOD).await.1.calls, ["add", "keep saved", "activate saved"]);
    }

    #[tokio::test]
    async fn a_network_manager_that_does_not_answer_ends_the_attempt() {
        let (ended, _) = attempt(World { security: WPA2, mute: true, ..World::default() }, GOOD).await;
        assert_eq!(ended, Err("GetDevices: NetworkManager does not answer".into()));
    }

    #[tokio::test]
    async fn it_says_it_is_the_password_only_when_networkmanager_does() {
        let why = |ended: Result<(), Failure>| ended.unwrap_err().why;
        let wpa2 = || World { security: WPA2, ..World::default() };
        assert_eq!(why(attempt(wpa2(), BAD).await.0), Why::WrongPassword);
        assert_eq!(why(attempt(World { saved: Some(saved("wpa-psk")), ..wpa2() }, BAD).await.0), Why::WrongPassword);
        // The good one too: what it is, is not known.
        assert_eq!(why(attempt(World { far: true, ..wpa2() }, BAD).await.0), Why::Other);
        assert_eq!(why(attempt(World { never_ends: true, ..wpa2() }, GOOD).await.0), Why::Other);
        assert_eq!(why(attempt(World { blabs: true, ..wpa2() }, BAD).await.0), Why::Other);
        let (ended, world) = attempt(World { denied: true, ..wpa2() }, GOOD).await;
        assert_eq!(why(ended), Why::NotAllowed);
        assert_eq!(world.calls, ["add"]);
    }

    #[tokio::test]
    async fn a_saved_network_connects_with_what_it_has() {
        let known = |password: &str| {
            let mut settings = saved("wpa-psk");
            settings.get_mut(SECURITY).unwrap().insert("psk".into(), owned(password));
            World { security: WPA2, saved: Some(settings), ..World::default() }
        };
        let open = || {
            let mut settings = saved("none");
            settings.remove(SECURITY);
            settings
        };
        let worlds = [
            (known(GOOD), Some(Ok(()))),
            (known(OLD), Some(Err(Why::WrongPassword))),
            (World { denied: true, ..known(GOOD) }, Some(Err(Why::NotAllowed))),
            (World { far: true, ..known(OLD) }, Some(Err(Why::Other))),
            // For `nmcli`: nothing saved, only an attempt's, nothing in the list, nothing to be read.
            (World { security: WPA2, ..World::default() }, None),
            (World { security: WPA2, left: true, ..World::default() }, None),
            (World { hidden_until_scan: true, ..known(GOOD) }, None),
            (World { unreadable: true, ..known(GOOD) }, None),
            (World { saved: Some(open()), ..World::default() }, Some(Ok(()))),
        ];
        for (world, expected) in worlds {
            let tried = expected.is_some();
            let before = world.saved.as_ref().map(password_of);
            let (ended, world) = just_connect(world).await;
            assert_eq!(ended.map(|e| e.map_err(|e| e.why)), expected);
            assert_eq!(world.calls, if tried { vec!["activate saved"] } else { vec![] });
            // It changes nothing.
            assert_eq!(world.saved.as_ref().map(password_of), before);
        }
    }

    /// With no password typed, as in the panels.
    async fn just_connect(world: World) -> (Option<Result<(), Failure>>, World) {
        let world: Shared = Arc::new(Mutex::new(world));
        let (_server, client) = talk_to(&world).await;
        let second = Duration::from_secs(1);
        let patience = Patience { scan: second, connect: second, whole: 5 * second };
        let ended = connect_without_password_on(&client, "Home", &patience).await;
        let world = std::mem::take(&mut *world.lock().unwrap());
        (ended, world)
    }

    #[tokio::test]
    async fn an_open_network_is_connected_and_saved_without_nmcli() {
        let (ended, world) = just_connect(World::default()).await;
        assert_eq!(ended, Some(Ok(())));
        assert_eq!(world.calls, ["add", "keep new"]);
        assert!(!world.on_disk.unwrap().contains_key(SECURITY));

        // What fails is told, and no password is asked for.
        let failed = |ended: Option<Result<(), Failure>>| ended.unwrap().map_err(|e| (e.why, e.asks));
        let (ended, world) = just_connect(World { denied: true, ..World::default() }).await;
        assert_eq!((failed(ended), world.calls), (Err((Why::NotAllowed, false)), vec!["add".to_string()]));
        let (ended, world) = just_connect(World { far: true, ..World::default() }).await;
        assert_eq!(failed(ended), Err((Why::Other, false)));
        assert_eq!(world.calls, ["add", "delete new"]);

        // OWE is for `nmcli`, and so is a saved one that cannot be read: it is not saved twice.
        let owe = World { security: (1, 0, 0x800), ..World::default() };
        let unread = World { saved: Some(saved("none")), unreadable: true, ..World::default() };
        for world in [owe, unread] {
            let (ended, world) = just_connect(world).await;
            assert!(ended.is_none() && world.calls.is_empty(), "{:?}", world.calls);
        }
    }

    #[tokio::test]
    async fn a_password_is_asked_for_only_where_one_may_help() {
        let asks = |ended: Option<Result<(), Failure>>| ended.unwrap().unwrap_err().asks;
        let known = || World { security: WPA2, saved: Some(saved("wpa-psk")), ..World::default() };
        assert!(asks(just_connect(known()).await.0));
        assert!(asks(just_connect(World { far: true, ..known() }).await.0));
        assert!(!asks(just_connect(World { denied: true, ..known() }).await.0));
        // One look at a NetworkManager that says nothing, and no `nmcli` after it.
        let before = Instant::now();
        assert!(!asks(just_connect(World { mute: true, ..known() }).await.0));
        assert!(before.elapsed() < LOOK + Duration::from_millis(700), "{:?}", before.elapsed());

        // After `nmcli`, as the list says.
        let of = |security| World { security, ..World::default() };
        let worlds =
            [(of(WPA2), false), (of((1, 0, 0)), false), (of((0, 0, 0)), true), (of((1, 0, 0x800)), true), (of((1, 0, 0x200)), true)];
        for (world, without) in worlds {
            let world: Shared = Arc::new(Mutex::new(world));
            let (_server, client) = talk_to(&world).await;
            assert_eq!(has_no_password_on(&client, "Home").await, without);
            assert!(!has_no_password_on(&client, "Elsewhere").await);
        }
    }

    #[tokio::test]
    async fn only_a_new_network_with_a_password_is_asked_about_first() {
        let new = World { security: WPA2, ..World::default() };
        let known = World { security: WPA2, saved: Some(saved("wpa-psk")), ..World::default() };
        // `nmcli` has something to do in these.
        let open = World::default();
        let enterprise = World { security: (1, 0, 0x200), ..World::default() };
        let attempted = World { security: WPA2, left: true, ..World::default() };
        // A saved one that does not take the password, and one that cannot be read, are saved all the same.
        let both_ways = World { security: (1, 0, PSK | 0x200), saved: Some(saved("wpa-eap")), ..World::default() };
        let mut no_password = saved("none");
        no_password.remove(SECURITY);
        let was_open = World { security: WPA2, saved: Some(no_password), ..World::default() };
        let silent = World { security: WPA2, saved: Some(saved("wpa-psk")), unreadable: true, ..World::default() };
        let worlds = [
            (new, true),
            (attempted, true),
            (known, false),
            (open, false),
            (enterprise, false),
            (both_ways, false),
            (was_open, false),
            (silent, false),
        ];
        for (world, asked) in worlds {
            let world: Shared = Arc::new(Mutex::new(world));
            let (_server, client) = talk_to(&world).await;
            assert_eq!(needs_password_on(&client, "Home").await, asked);
            assert!(!needs_password_on(&client, "Elsewhere").await);
            assert!(world.lock().unwrap().calls.is_empty());
        }
    }

    #[tokio::test]
    async fn an_enterprise_network_is_not_given_the_password() {
        let enterprise = World { security: (1, 0, 0x200), saved: Some(saved("wpa-eap")), ..World::default() };
        let (ended, world) = attempt(enterprise, GOOD).await;
        assert!(ended.unwrap_err().to_string().contains("enterprise"));
        assert!(world.calls.is_empty() && world.given.is_none(), "{:?}", world.calls);
        let (ended, world) = attempt(World::default(), GOOD).await;
        assert!(ended.is_err());
        assert!(world.calls.is_empty(), "{:?}", world.calls);
    }

    #[tokio::test]
    async fn a_network_that_left_the_list_is_looked_for_once() {
        let world = World { security: WPA2, hidden_until_scan: true, ..World::default() };
        let (ended, world) = attempt(world, GOOD).await;
        assert_eq!(ended, Ok(()));
        assert_eq!(world.calls, ["scan", "add", "keep new"]);
    }

    #[tokio::test]
    async fn the_password_is_in_no_error() {
        // `attempt` looks at the error.
        let (ended, _) = attempt(World { security: WPA2, blabs: true, ..World::default() }, BAD).await;
        assert_eq!(ended, Err("AddAndActivateConnection2 failed".into()));
    }

    #[test]
    fn the_kind_of_network_comes_from_its_flags() {
        assert_eq!(Security::of(0, 0, 0), Security::Open);
        assert_eq!(Security::of(1, 0, 0), Security::Wep);
        assert_eq!(Security::of(1, 0x100, 0x100), Security::Personal("wpa-psk"));
        assert_eq!(Security::of(1, 0, 0x100 | 0x400), Security::Personal("wpa-psk"));
        assert_eq!(Security::of(1, 0, 0x400), Security::Personal("sae"));
        assert_eq!(Security::of(1, 0, 0x200), Security::Enterprise);
        // OWE: encrypted, and open.
        assert_eq!(Security::of(1, 0, 0x800), Security::Other);
        assert_eq!(Security::of(0, 0, 0x1000), Security::Other);
    }

    #[test]
    fn a_wep_key_goes_where_wep_keeps_it() {
        let mut security = HashMap::new();
        set_password(&mut security, Security::Wep, "abcde");
        assert_eq!(String::try_from(security.remove("wep-key0").unwrap()).unwrap(), "abcde");
        assert_eq!(u32::try_from(security.remove("wep-key-type").unwrap()).unwrap(), 1);
        assert!(!security.contains_key("psk"));
    }
}
