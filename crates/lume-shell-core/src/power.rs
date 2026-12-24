//! Power: the battery as UPower shows it (its DisplayDevice, the sum of the
//! system's batteries) and whether the machine runs on it.

use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::watch;
use zbus::zvariant::OwnedValue;

use crate::hypr::publish;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// There is a battery at all.
    pub present: bool,
    /// 0 to 1, in whole percents.
    pub level: f64,
    pub charging: bool,
    /// On AC power (charging or full).
    pub plugged: bool,
    pub full: bool,
    /// Seconds in whole minutes, 0 when unknown.
    pub time_to_empty: i64,
    pub time_to_full: i64,
    /// power-profiles-daemon: the active profile and the ones offered.
    pub profile: String,
    pub profiles: Vec<String>,
}

const PROFILES_DEST: &str = "net.hadess.PowerProfiles";
const PROFILES_PATH: &str = "/net/hadess/PowerProfiles";

async fn profiles_proxy(conn: &zbus::Connection) -> zbus::Result<zbus::fdo::PropertiesProxy<'static>> {
    zbus::fdo::PropertiesProxy::builder(conn).destination(PROFILES_DEST)?.path(PROFILES_PATH)?.build().await
}

fn profiles_iface() -> zbus::names::InterfaceName<'static> {
    zbus::names::InterfaceName::from_static_str_unchecked("net.hadess.PowerProfiles")
}

async fn read_profiles(conn: &zbus::Connection) -> (String, Vec<String>) {
    let Ok(p) = profiles_proxy(conn).await else { return (String::new(), Vec::new()) };
    let active = p
        .get(profiles_iface().into(), "ActiveProfile")
        .await
        .ok()
        .and_then(|v| String::try_from(v).ok())
        .unwrap_or_default();
    let list = p
        .get(profiles_iface().into(), "Profiles")
        .await
        .ok()
        .and_then(|v| Vec::<std::collections::HashMap<String, OwnedValue>>::try_from(v).ok())
        .map(|l| l.into_iter().filter_map(|m| String::try_from(m.get("Profile")?.try_clone().ok()?).ok()).collect())
        .unwrap_or_else(|| vec!["power-saver".into(), "balanced".into(), "performance".into()]);
    (active, list)
}

/// Switches power-profiles-daemon's profile ("power-saver", "balanced", "performance").
pub async fn set_profile(profile: &str) {
    let Ok(conn) = zbus::Connection::system().await else { return };
    let Ok(p) = profiles_proxy(&conn).await else { return };
    let value = zbus::zvariant::Value::from(profile);
    if let Err(err) = p.set(profiles_iface().into(), "ActiveProfile", value).await {
        log::warn!("power profile: {err}");
    }
}

const DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";

/// What a peripheral's battery belongs to (UPower's device kinds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PeripheralKind {
    Mouse,
    Keyboard,
    Headset,
    Phone,
    Tablet,
    Controller,
    Pen,
    Other,
}

/// A battery that does not power the machine: a mouse, a keyboard, a headset.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Peripheral {
    pub kind: PeripheralKind,
    /// 0 to 100.
    pub percent: u8,
    pub model: String,
}

fn peripheral_kind(up_kind: u32) -> PeripheralKind {
    // UPower's UpDeviceKind: 5 mouse, 6 keyboard, 8 phone, 10 tablet, 12
    // gaming input, 13 pen, 17 headset, 19 headphones.
    match up_kind {
        5 => PeripheralKind::Mouse,
        6 => PeripheralKind::Keyboard,
        8 => PeripheralKind::Phone,
        10 => PeripheralKind::Tablet,
        12 => PeripheralKind::Controller,
        13 => PeripheralKind::Pen,
        17 | 19 => PeripheralKind::Headset,
        _ => PeripheralKind::Other,
    }
}

/// What UPower says of one of its devices, as [`peripheral`] reads it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Reading<'a> {
    power_supply: bool,
    up_kind: u32,
    present: bool,
    percentage: f64,
    /// UPower's UpDeviceState: 0 unknown.
    state: u32,
    model: &'a str,
}

/// A device that is a peripheral's battery, or none: not line power (kind
/// 1), not a battery that powers the machine (PowerSupply), and present. A
/// battery whose kind is plain "battery" (2) but powers nothing of the
/// machine is a peripheral too; 0 % is a level only when UPower knows the
/// state (it says 0 for "unknown" too).
fn peripheral(r: Reading) -> Option<Peripheral> {
    if r.power_supply || r.up_kind == 1 || !r.present || r.percentage < 0.0 || (r.percentage <= 0.0 && r.state == 0) {
        return None;
    }
    Some(Peripheral {
        kind: peripheral_kind(r.up_kind),
        percent: r.percentage.round().clamp(0.0, 100.0) as u8,
        model: r.model.trim().to_string(),
    })
}

/// The batteries UPower knows that do not power the machine, in UPower's
/// order. Empty when UPower is not there.
async fn read_peripherals(conn: &zbus::Connection) -> Vec<Peripheral> {
    let Ok(upower) = zbus::Proxy::new(conn, "org.freedesktop.UPower", "/org/freedesktop/UPower", "org.freedesktop.UPower").await else {
        return Vec::new();
    };
    let Ok(paths) = upower.call::<_, _, Vec<zbus::zvariant::OwnedObjectPath>>("EnumerateDevices", &()).await else {
        return Vec::new();
    };
    let iface = zbus::names::InterfaceName::from_static_str_unchecked("org.freedesktop.UPower.Device");
    let mut out = Vec::new();
    for path in paths {
        let Ok(builder) = zbus::fdo::PropertiesProxy::builder(conn).destination("org.freedesktop.UPower").and_then(|b| b.path(path)) else {
            continue;
        };
        let Ok(props) = builder.build().await else { continue };
        let Ok(all) = props.get_all(iface.clone().into()).await else { continue };
        let get = |k: &str| all.get(k).and_then(|v| v.try_clone().ok());
        let model = get("Model").and_then(|v| String::try_from(v).ok()).unwrap_or_default();
        let reading = Reading {
            power_supply: get("PowerSupply").and_then(|v| bool::try_from(v).ok()).unwrap_or(true),
            up_kind: get("Type").and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
            present: get("IsPresent").and_then(|v| bool::try_from(v).ok()).unwrap_or(false),
            percentage: get("Percentage").and_then(|v| f64::try_from(v).ok()).unwrap_or(-1.0),
            state: get("State").and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
            model: &model,
        };
        out.extend(peripheral(reading));
    }
    out
}

/// The peripherals' batteries, live: read again when UPower adds or removes
/// a device or a property of one changes, on one connection. The task ends
/// when the receiver is dropped.
pub fn spawn_peripherals() -> watch::Receiver<Vec<Peripheral>> {
    let (tx, rx) = watch::channel(Vec::new());
    tokio::spawn(async move {
        loop {
            let conn = tokio::select! {
                _ = tx.closed() => return,
                conn = zbus::Connection::system() => conn,
            };
            if let Ok(conn) = conn {
                // DeviceAdded and DeviceRemoved, and any device's PropertiesChanged.
                let rules = (
                    zbus::MatchRule::builder()
                        .msg_type(zbus::message::Type::Signal)
                        .sender("org.freedesktop.UPower")
                        .and_then(|r| r.interface("org.freedesktop.UPower"))
                        .map(|r| r.build()),
                    zbus::MatchRule::builder()
                        .msg_type(zbus::message::Type::Signal)
                        .sender("org.freedesktop.UPower")
                        .and_then(|r| r.interface("org.freedesktop.DBus.Properties"))
                        .and_then(|r| r.member("PropertiesChanged"))
                        .and_then(|r| r.path_namespace("/org/freedesktop/UPower/devices"))
                        .map(|r| r.build()),
                );
                if let (Ok(a), Ok(b)) = rules
                    && let (Ok(a), Ok(b)) = (
                        zbus::MessageStream::for_match_rule(a, &conn, Some(16)).await,
                        zbus::MessageStream::for_match_rule(b, &conn, Some(16)).await,
                    )
                {
                    // Subscribed before the first reading: no change falls between.
                    publish(&tx, read_peripherals(&conn).await);
                    let mut stream = futures_util::stream::select(a, b);
                    loop {
                        tokio::select! {
                            _ = tx.closed() => return,
                            m = stream.next() => match m {
                                Some(Ok(_)) => publish(&tx, read_peripherals(&conn).await),
                                _ => break,
                            },
                        }
                    }
                }
            }
            if pause(&tx, 5).await {
                return;
            }
        }
    });
    rx
}

/// Waits `secs`, or less if every receiver of `tx` is gone: then true.
async fn pause<T>(tx: &watch::Sender<T>, secs: u64) -> bool {
    tokio::select! {
        _ = tx.closed() => true,
        _ = tokio::time::sleep(Duration::from_secs(secs)) => false,
    }
}

/// UPower's estimates move with every poll of the battery. They are kept as
/// fine as they are shown (a percent, a minute), so that a reading which shows
/// the same is the same state and redraws nothing.
fn shown_level(percentage: f64) -> f64 {
    (percentage.round() / 100.0).clamp(0.0, 1.0)
}

fn shown_time(seconds: i64) -> i64 {
    if seconds <= 0 {
        return 0;
    }
    // Under half a minute is still a known time.
    ((seconds + 30) / 60 * 60).max(1)
}

async fn read(conn: &zbus::Connection) -> zbus::Result<State> {
    let dev = zbus::fdo::PropertiesProxy::builder(conn)
        .destination("org.freedesktop.UPower")?
        .path(DEVICE)?
        .build()
        .await?;
    let iface = zbus::names::InterfaceName::from_static_str_unchecked("org.freedesktop.UPower.Device");
    let props = dev.get_all(iface.into()).await?;
    let get = |k: &str| props.get(k).cloned();
    let f = |v: Option<OwnedValue>| v.and_then(|v| f64::try_from(v).ok()).unwrap_or(0.0);
    let u = |v: Option<OwnedValue>| v.and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
    let b = |v: Option<OwnedValue>| v.and_then(|v| bool::try_from(v).ok()).unwrap_or(false);
    let upower = zbus::fdo::PropertiesProxy::builder(conn)
        .destination("org.freedesktop.UPower")?
        .path("/org/freedesktop/UPower")?
        .build()
        .await?;
    let on_battery = upower
        .get(zbus::names::InterfaceName::from_static_str_unchecked("org.freedesktop.UPower").into(), "OnBattery")
        .await
        .ok()
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false);
    // UPower states: 1 charging, 2 discharging, 4 fully charged, 5 pending charge.
    let state = u(get("State"));
    let i = |v: Option<OwnedValue>| v.and_then(|v| i64::try_from(v).ok()).unwrap_or(0);
    let (profile, profiles) = read_profiles(conn).await;
    Ok(State {
        present: b(get("IsPresent")),
        level: shown_level(f(get("Percentage"))),
        charging: state == 1,
        plugged: !on_battery,
        full: state == 4,
        time_to_empty: shown_time(i(get("TimeToEmpty"))),
        time_to_full: shown_time(i(get("TimeToFull"))),
        profile,
        profiles,
    })
}

pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    tokio::spawn(async move {
        // Ends when every receiver is gone (a widget that stops showing it).
        loop {
            let Ok(conn) = zbus::Connection::system().await else {
                if pause(&tx, 5).await {
                    return;
                }
                continue;
            };
            if let Ok(s) = read(&conn).await {
                publish(&tx, s);
            }
            // Property changes of UPower's and power-profiles-daemon's objects only.
            let rule = |sender: &'static str| {
                zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender(sender)
                    .and_then(|r| r.interface("org.freedesktop.DBus.Properties"))
                    .and_then(|r| r.member("PropertiesChanged"))
                    .map(|r| r.build())
            };
            let (Ok(a), Ok(b)) = (rule("org.freedesktop.UPower"), rule(PROFILES_DEST)) else { return };
            let (Ok(a), Ok(b)) = (
                zbus::MessageStream::for_match_rule(a, &conn, Some(16)).await,
                zbus::MessageStream::for_match_rule(b, &conn, Some(16)).await,
            ) else {
                if pause(&tx, 5).await {
                    return;
                }
                continue;
            };
            let mut stream = futures_util::stream::select(a, b);
            loop {
                tokio::select! {
                    _ = tx.closed() => return,
                    m = stream.next() => match m {
                        Some(Ok(_)) => {
                            if let Ok(s) = read(&conn).await {
                                publish(&tx, s);
                            }
                        }
                        _ => break,
                    },
                }
            }
            if pause(&tx, 2).await {
                return;
            }
        }
    });
    rx
}

const LOGIN1_DEST: &str = "org.freedesktop.login1";
const LOGIN1_PATH: &str = "/org/freedesktop/login1";
const LOGIN1_IFACE: &str = "org.freedesktop.login1.Manager";

/// A system power action dispatched through `systemd-logind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    /// Suspend to RAM (`Suspend`).
    Suspend,
    /// Suspend to disk (`Hibernate`).
    Hibernate,
    /// Reboot the machine (`Reboot`).
    Reboot,
    /// Power off the machine (`PowerOff`).
    PowerOff,
}

impl PowerAction {
    fn method(self) -> &'static str {
        match self {
            PowerAction::Suspend => "Suspend",
            PowerAction::Hibernate => "Hibernate",
            PowerAction::Reboot => "Reboot",
            PowerAction::PowerOff => "PowerOff",
        }
    }
}

/// Asks `systemd-logind` (`org.freedesktop.login1.Manager.CanHibernate`) whether
/// the machine can hibernate; returns `true` only when the reply is `"yes"`.
pub async fn can_hibernate() -> bool {
    let Ok(conn) = zbus::Connection::system().await else {
        return false;
    };
    let reply = match conn
        .call_method(Some(LOGIN1_DEST), LOGIN1_PATH, Some(LOGIN1_IFACE), "CanHibernate", &())
        .await
    {
        Ok(r) => r,
        Err(err) => {
            log::warn!("power CanHibernate: {err}");
            return false;
        }
    };
    match reply.body().deserialize::<String>() {
        Ok(answer) => answer == "yes",
        Err(err) => {
            log::warn!("power CanHibernate decode: {err}");
            false
        }
    }
}

/// Dispatches `action` through `systemd-logind` with `interactive = true`.
pub async fn act(action: PowerAction) {
    let Ok(conn) = zbus::Connection::system().await else {
        log::warn!("power {}: failed to connect to system bus", action.method());
        return;
    };
    let method = action.method();
    if let Err(err) = conn
        .call_method(Some(LOGIN1_DEST), LOGIN1_PATH, Some(LOGIN1_IFACE), method, &(true,))
        .await
    {
        log::warn!("power {method}: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peripherals_are_the_batteries_that_power_nothing_of_the_machine() {
        let mouse = Reading { up_kind: 5, present: true, percentage: 100.0, state: 4, model: " MX Anywhere 3S ", ..Default::default() };
        assert_eq!(peripheral(mouse), Some(Peripheral { kind: PeripheralKind::Mouse, percent: 100, model: "MX Anywhere 3S".into() }));
        // A plain "battery" that powers nothing of the machine: a peripheral of another kind.
        let pen = Reading { up_kind: 2, state: 2, percentage: 41.6, ..mouse };
        assert_eq!(peripheral(pen).map(|p| (p.kind, p.percent)), Some((PeripheralKind::Other, 42)));
        // Empty, and UPower knows it: shown at 0 %.
        assert_eq!(peripheral(Reading { percentage: 0.0, state: 2, ..mouse }).map(|p| p.percent), Some(0));
        // Not peripherals: the machine's battery, line power, one not there, an unknown 0.
        assert_eq!(peripheral(Reading { power_supply: true, up_kind: 2, ..mouse }), None);
        assert_eq!(peripheral(Reading { up_kind: 1, ..mouse }), None);
        assert_eq!(peripheral(Reading { present: false, ..mouse }), None);
        assert_eq!(peripheral(Reading { percentage: 0.0, state: 0, ..mouse }), None);
        assert_eq!(peripheral(Reading { percentage: -1.0, ..mouse }), None);
        assert_eq!(peripheral_kind(17), PeripheralKind::Headset);
        assert_eq!(peripheral_kind(19), PeripheralKind::Headset);
        assert_eq!(peripheral_kind(6), PeripheralKind::Keyboard);
        for (n, kind) in [(8, PeripheralKind::Phone), (10, PeripheralKind::Tablet), (12, PeripheralKind::Controller), (13, PeripheralKind::Pen)] {
            assert_eq!(peripheral_kind(n), kind);
        }
    }

    #[test]
    fn readings_are_as_fine_as_shown() {
        assert_eq!(shown_level(56.4), shown_level(55.6));
        assert_eq!((shown_level(56.4) * 100.0).round(), 56.0);
        assert_ne!(shown_level(56.4), shown_level(56.6));
        assert_eq!(shown_level(0.0), 0.0);
        assert_eq!(shown_level(100.0), 1.0);
        // The popover shows hours and minutes: 1:30.
        assert_eq!(shown_time(5400), 5400);
        assert_eq!(shown_time(5371), 5400);
        assert_eq!(shown_time(5429), 5400);
        assert_eq!(shown_time(5430), 5460);
        assert_eq!(shown_time(0), 0, "unknown stays unknown");
        assert_eq!(shown_time(-5), 0);
        assert_eq!(shown_time(12), 1, "known, however short");
    }
}
