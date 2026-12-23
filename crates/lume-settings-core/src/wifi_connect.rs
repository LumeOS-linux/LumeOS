// SPDX-License-Identifier: GPL-3.0-or-later
//! Connecting to a Wi-Fi network with a password that was typed, over NetworkManager's D-Bus.
//!
//! `nmcli device wifi connect` takes the password as an argument only, and the arguments of a
//! process are there for every program of the machine to read. Here the password goes in a message
//! to NetworkManager and nowhere else: no process, no log, no error.
//!
//! Until the network is up NetworkManager has it in memory only (a file of root's under `/run`):
//! a wrong one never takes the place of the one saved, nor leaves a profile of its own on disk.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::time::{Instant, sleep, timeout_at};
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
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
const IN_MEMORY: u32 = 0x2;
const BLOCK_AUTOCONNECT: u32 = 0x20;
/// `NM_ACTIVE_CONNECTION_STATE_*`.
const ACTIVATED: u32 = 2;
const DEACTIVATING: u32 = 3;

type Settings = HashMap<String, HashMap<String, OwnedValue>>;

/// How long things may take.
struct Patience {
    /// A network that is not in the list is looked for once more.
    scan: Duration,
    /// As `nmcli` waits.
    connect: Duration,
}

const PATIENCE: Patience = Patience { scan: Duration::from_secs(10), connect: Duration::from_secs(90) };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Security {
    Open,
    Wep,
    /// The `key-mgmt` for it.
    Personal(&'static str),
    Enterprise,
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
        } else {
            Security::Open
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
/// up, the profile already saved for it is as it was, and one made here is gone.
pub async fn connect(ssid: &str, password: &str) -> Result<(), String> {
    let conn = zbus::Connection::system().await.map_err(|e| format!("no system bus: {e}"))?;
    connect_on(&conn, ssid, password, &PATIENCE).await
}

async fn connect_on(conn: &zbus::Connection, ssid: &str, password: &str, patience: &Patience) -> Result<(), String> {
    let network = look_for(conn, ssid, patience.scan).await?;
    match network.security {
        Security::Enterprise => return Err("an enterprise network (802.1X) needs more than a password".into()),
        Security::Open => return Err("the network takes no password".into()),
        Security::Wep | Security::Personal(_) => {}
    }

    // Before anything is asked for: the end of a quick one is not missed.
    let mut states = state_changes(conn).await?;
    let (profile, before, active) = match saved_profile(conn, &network).await {
        Some((profile, before)) => {
            let mut settings = copy_of(&before);
            set_password(settings.entry(SECURITY.into()).or_default(), network.security, password);
            update(conn, &profile, settings, IN_MEMORY | BLOCK_AUTOCONNECT, password).await?;
            let args = (&profile, &network.device, &network.access_point);
            let active = call::<_, OwnedObjectPath>(conn, NM_PATH, NM, "ActivateConnection", &args, password).await;
            (profile, Some(before), active)
        }
        None => {
            let options = HashMap::from([("persist", Value::from("memory"))]);
            let args = (new_profile(&network, password), &network.device, &network.access_point, options);
            let (profile, active, _): (OwnedObjectPath, OwnedObjectPath, HashMap<String, OwnedValue>) =
                call(conn, NM_PATH, NM, "AddAndActivateConnection2", &args, password).await?;
            (profile, None, Ok(active))
        }
    };
    let ended = match active {
        Ok(active) => connected(conn, &mut states, &active, Instant::now() + patience.connect).await,
        Err(e) => Err(e),
    };

    let settled = match (&ended, before) {
        // No settings: the ones it has now.
        (Ok(()), _) => update(conn, &profile, Settings::new(), TO_DISK, password).await,
        (Err(_), Some(before)) => update(conn, &profile, before, TO_DISK, password).await,
        (Err(_), None) => call(conn, profile.as_str(), PROFILE, "Delete", &(), password).await,
    };
    if let Err(e) = settled {
        let left = if ended.is_ok() { "the password is not saved" } else { "the profile is not as it was" };
        log::warn!("wifi: {left}: {e}");
    }
    ended
}

async fn update(
    conn: &zbus::Connection,
    profile: &OwnedObjectPath,
    settings: Settings,
    flags: u32,
    password: &str,
) -> Result<(), String> {
    let nothing: HashMap<&str, Value<'_>> = HashMap::new();
    let args = (settings, flags, nothing);
    let _: HashMap<String, OwnedValue> =
        call(conn, profile.as_str(), PROFILE, "Update2", &args, password).await?;
    Ok(())
}

/// The access point of `ssid` to connect to, looked for again when none is known.
async fn look_for(conn: &zbus::Connection, ssid: &str, patience: Duration) -> Result<Network, String> {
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

async fn wifi_devices(conn: &zbus::Connection) -> Result<Vec<OwnedObjectPath>, String> {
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

/// The profile for that network which its device can use, the last one used first, with the
/// password it has.
async fn saved_profile(conn: &zbus::Connection, network: &Network) -> Option<(OwnedObjectPath, Settings)> {
    let usable: Vec<OwnedObjectPath> =
        property(conn, network.device.as_str(), DEVICE, "AvailableConnections").await.unwrap_or_default();
    let mut best: Option<(u64, OwnedObjectPath, Settings)> = None;
    for profile in usable {
        let Ok(settings) = call::<_, Settings>(conn, profile.as_str(), PROFILE, "GetSettings", &(), "").await else {
            continue;
        };
        if setting::<Vec<u8>>(&settings, "802-11-wireless", "ssid").as_ref() != Some(&network.ssid) {
            continue;
        }
        let key_mgmt: Option<String> = setting(&settings, SECURITY, "key-mgmt");
        let same = match network.security {
            Security::Personal(_) => matches!(key_mgmt.as_deref(), Some("wpa-psk" | "sae")),
            Security::Wep => key_mgmt.as_deref() == Some("none"),
            Security::Open | Security::Enterprise => false,
        };
        let used = setting(&settings, "connection", "timestamp").unwrap_or(0u64);
        if same && best.as_ref().is_none_or(|(old, ..)| used > *old) {
            best = Some((used, profile, settings));
        }
    }
    let (_, profile, mut settings) = best?;
    // `GetSettings` leaves the secrets out, and an update without them would drop them.
    if let Ok(secrets) = call::<_, Settings>(conn, profile.as_str(), PROFILE, "GetSecrets", &(SECURITY,), "").await {
        for (group, values) in secrets {
            settings.entry(group).or_default().extend(values);
        }
    }
    Some((profile, settings))
}

/// What is left out NetworkManager fills in for the access point, the name of the profile too.
fn new_profile(network: &Network, password: &str) -> Settings {
    let mut security = HashMap::new();
    let key_mgmt = if let Security::Personal(way) = network.security { way } else { "none" };
    security.insert("key-mgmt".into(), owned(key_mgmt));
    set_password(&mut security, network.security, password);
    HashMap::from([
        ("connection".into(), HashMap::from([("type".into(), owned("802-11-wireless"))])),
        ("802-11-wireless".into(), HashMap::from([("ssid".into(), owned(network.ssid.clone()))])),
        (SECURITY.into(), security),
    ])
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

async fn state_changes(conn: &zbus::Connection) -> Result<zbus::MessageStream, String> {
    let rule = || {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(ACTIVE)?
            .member("StateChanged")?;
        // Nobody else's on the system bus. The tests have no bus, and no names.
        Ok::<_, zbus::Error>(if conn.is_bus() { rule.sender(NM)?.build() } else { rule.build() })
    };
    let rule = rule().map_err(|e| e.to_string())?;
    zbus::MessageStream::for_match_rule(rule, conn, Some(16)).await.map_err(|e| e.to_string())
}

/// Waits for `active` to be up, or to be over.
async fn connected(
    conn: &zbus::Connection,
    states: &mut zbus::MessageStream,
    active: &OwnedObjectPath,
    deadline: Instant,
) -> Result<(), String> {
    // It may have got there before this knew its name; one that is over is not there to be read.
    match property::<u32>(conn, active.as_str(), ACTIVE, "State").await {
        Some(ACTIVATED) => return Ok(()),
        Some(state) if state < DEACTIVATING => {}
        _ => return Err("the connection did not come up".into()),
    }
    loop {
        let message = match timeout_at(deadline, states.next()).await {
            Err(_) => return Err("the connection took too long".into()),
            Ok(None) => return Err("NetworkManager is gone".into()),
            Ok(Some(Err(_))) => continue,
            Ok(Some(Ok(message))) => message,
        };
        if message.header().path().map(|p| p.as_str()) != Some(active.as_str()) {
            continue;
        }
        match message.body().deserialize::<(u32, u32)>() {
            Ok((ACTIVATED, _)) => return Ok(()),
            Ok((state, reason)) if state >= DEACTIVATING => {
                return Err(format!("the connection did not come up (NetworkManager's reason {reason})"));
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
) -> Result<R, String>
where
    A: serde::Serialize + DynamicType,
    R: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    let failed = |e: zbus::Error| {
        let why = e.to_string();
        if !password.is_empty() && why.contains(password) {
            format!("{method} failed")
        } else {
            format!("{method}: {why}")
        }
    };
    let reply = conn.call_method(Some(NM), path, Some(interface), method, args).await.map_err(failed)?;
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
        /// It answers with the password in the error.
        blabs: bool,
        state: u32,
    }

    type Shared = Arc<Mutex<World>>;

    struct Manager(Shared);
    struct Device(Shared, u32);
    struct Wireless(Shared);
    struct AccessPoint(Shared);
    struct Profile(Shared, &'static str);
    struct Active(Shared);

    impl Manager {
        fn password(&self) -> String {
            let world = self.0.lock().unwrap();
            let given = world.given.as_ref().or(world.saved.as_ref()).unwrap();
            setting(given, SECURITY, "psk").or_else(|| setting(given, SECURITY, "wep-key0")).unwrap_or_default()
        }

        /// The connection starts now and ends in a moment, as the password says.
        fn start(&self, emitter: &SignalEmitter<'_>) {
            let good = self.password() == GOOD;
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
                conn.emit_signal(None::<&str>, UP, ACTIVE, "StateChanged", &end).await.unwrap();
            });
        }
    }

    #[interface(name = "org.freedesktop.NetworkManager")]
    impl Manager {
        fn get_devices(&self) -> Vec<OwnedObjectPath> {
            vec![path(CABLE), path(DEV)]
        }

        fn activate_connection(
            &self,
            profile: OwnedObjectPath,
            device: OwnedObjectPath,
            point: OwnedObjectPath,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) -> OwnedObjectPath {
            assert_eq!((profile.as_str(), device.as_str(), point.as_str()), (SAVED, DEV, AP));
            self.0.lock().unwrap().calls.push("activate".into());
            self.start(&emitter);
            path(UP)
        }

        fn add_and_activate_connection2(
            &self,
            profile: Settings,
            device: OwnedObjectPath,
            point: OwnedObjectPath,
            options: HashMap<String, OwnedValue>,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) -> zbus::fdo::Result<(OwnedObjectPath, OwnedObjectPath, HashMap<String, OwnedValue>)> {
            assert_eq!((device.as_str(), point.as_str()), (DEV, AP));
            {
                let mut world = self.0.lock().unwrap();
                world.calls.push("add".into());
                assert_eq!(options.get("persist").map(|v| v.to_string()).as_deref(), Some("\"memory\""));
                world.given = Some(profile);
                if world.blabs {
                    return Err(zbus::fdo::Error::Failed(format!("bad psk '{BAD}'")));
                }
            }
            self.start(&emitter);
            Ok((path(NEW), path(UP), HashMap::new()))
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
            self.0.lock().unwrap().saved.iter().map(|_| path(SAVED)).collect()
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
        fn get_settings(&self) -> Settings {
            let mut settings = copy_of(self.0.lock().unwrap().saved.as_ref().unwrap());
            // As NetworkManager does.
            settings.get_mut(SECURITY).unwrap().remove("psk");
            settings
        }

        fn get_secrets(&self, group: &str) -> Settings {
            let psk: String = setting(self.0.lock().unwrap().saved.as_ref().unwrap(), group, "psk").unwrap();
            HashMap::from([(group.to_string(), HashMap::from([("psk".into(), owned(psk))]))])
        }

        fn update2(
            &self,
            settings: Settings,
            flags: u32,
            _args: HashMap<String, OwnedValue>,
        ) -> HashMap<String, OwnedValue> {
            let mut world = self.0.lock().unwrap();
            let on_disk = flags & 0x1 != 0;
            world.calls.push(format!("{} {}", if on_disk { "keep" } else { "try" }, self.1));
            if !settings.is_empty() {
                world.given = Some(settings);
            }
            if on_disk {
                world.on_disk = world.given.as_ref().map(copy_of);
            }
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
                HashMap::from([("id".into(), owned("Home")), ("type".into(), owned("802-11-wireless"))]),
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
    async fn attempt(world: World, password: &str) -> (Result<(), String>, World) {
        let _ = log::set_logger(&LOG).map(|()| log::set_max_level(log::LevelFilter::Trace));
        let world: Shared = Arc::new(Mutex::new(world));
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let w = || world.clone();
        let server = zbus::connection::Builder::unix_stream(a)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at(NM_PATH, Manager(w()))
            .and_then(|s| s.serve_at(CABLE, Device(w(), 1)))
            .and_then(|s| s.serve_at(DEV, Device(w(), 2)))
            .and_then(|s| s.serve_at(DEV, Wireless(w())))
            .and_then(|s| s.serve_at(AP, AccessPoint(w())))
            .and_then(|s| s.serve_at(SAVED, Profile(w(), "saved")))
            .and_then(|s| s.serve_at(NEW, Profile(w(), "new")))
            .and_then(|s| s.serve_at(UP, Active(w())))
            .unwrap();
        let client = zbus::connection::Builder::unix_stream(b).p2p();
        let (_server, client) = tokio::try_join!(server.build(), client.build()).unwrap();
        let patience = Patience { scan: Duration::from_secs(2), connect: Duration::from_millis(400) };
        let ended = connect_on(&client, "Home", password, &patience).await;
        if let Err(e) = &ended {
            assert!(!e.contains(password), "the password is in the error: {e}");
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
            assert_eq!(world.calls, ["try saved", "activate", "keep saved"]);
            let on_disk = world.on_disk.as_ref().unwrap();
            let psk: Option<String> = setting(on_disk, SECURITY, "psk");
            assert_eq!(psk.as_deref(), Some(if connects { GOOD } else { OLD }));
            // The new one is kept by NetworkManager, not asked of an agent that is not there.
            let flags: Option<u32> = setting(on_disk, SECURITY, "psk-flags");
            assert_eq!(flags, if connects { None } else { Some(1) });
            // The rest of the profile as it was.
            let id: Option<String> = setting(on_disk, "connection", "id");
            assert_eq!(id.as_deref(), Some("Home"));
        }
    }

    #[tokio::test]
    async fn an_enterprise_network_is_not_given_the_password() {
        let enterprise = World { security: (1, 0, 0x200), saved: Some(saved("wpa-eap")), ..World::default() };
        let (ended, world) = attempt(enterprise, GOOD).await;
        assert!(ended.unwrap_err().contains("enterprise"));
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
        assert_eq!(Security::of(1, 0, 0x800), Security::Open);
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
