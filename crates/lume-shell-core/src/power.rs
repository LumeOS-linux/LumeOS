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
    // UPower's UpDeviceKind: 5 mouse, 6 keyboard, 17 headset, 19 headphones.
    match up_kind {
        5 => PeripheralKind::Mouse,
        6 => PeripheralKind::Keyboard,
        17 | 19 => PeripheralKind::Headset,
        _ => PeripheralKind::Other,
    }
}

/// The batteries UPower knows that do not power the machine (its own and the
/// line power left out), in UPower's order. Empty when UPower is not there.
pub async fn peripherals() -> Vec<Peripheral> {
    let Ok(conn) = zbus::Connection::system().await else { return Vec::new() };
    let Ok(upower) = zbus::Proxy::new(&conn, "org.freedesktop.UPower", "/org/freedesktop/UPower", "org.freedesktop.UPower").await else {
        return Vec::new();
    };
    let Ok(paths) = upower.call::<_, _, Vec<zbus::zvariant::OwnedObjectPath>>("EnumerateDevices", &()).await else {
        return Vec::new();
    };
    let iface = zbus::names::InterfaceName::from_static_str_unchecked("org.freedesktop.UPower.Device");
    let mut out = Vec::new();
    for path in paths {
        let Ok(builder) = zbus::fdo::PropertiesProxy::builder(&conn).destination("org.freedesktop.UPower").and_then(|b| b.path(path)) else {
            continue;
        };
        let Ok(props) = builder.build().await else { continue };
        let Ok(all) = props.get_all(iface.clone().into()).await else { continue };
        let get = |k: &str| all.get(k).and_then(|v| v.try_clone().ok());
        let powers_machine = get("PowerSupply").and_then(|v| bool::try_from(v).ok()).unwrap_or(true);
        let up_kind = get("Type").and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
        let present = get("IsPresent").and_then(|v| bool::try_from(v).ok()).unwrap_or(false);
        let percentage = get("Percentage").and_then(|v| f64::try_from(v).ok()).unwrap_or(0.0);
        // 1 is line power, 2 a battery of the machine.
        if powers_machine || up_kind <= 2 || !present || percentage <= 0.0 {
            continue;
        }
        out.push(Peripheral {
            kind: peripheral_kind(up_kind),
            percent: percentage.round().clamp(0.0, 100.0) as u8,
            model: get("Model").and_then(|v| String::try_from(v).ok()).unwrap_or_default(),
        });
    }
    out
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
        loop {
            let Ok(conn) = zbus::Connection::system().await else {
                tokio::time::sleep(Duration::from_secs(5)).await;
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
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let mut stream = futures_util::stream::select(a, b);
            while let Some(Ok(_)) = stream.next().await {
                if let Ok(s) = read(&conn).await {
                    publish(&tx, s);
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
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
