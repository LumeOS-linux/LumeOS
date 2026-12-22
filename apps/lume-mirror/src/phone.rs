//! Which phone, and how to run something on it: through Lume Connect
//! (`lumed`, which reaches it over the network or its relay, with Shizuku at
//! the other end), or through adb when asked for one or when there is no
//! Lume Connect.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

/// Whether to go by Lume Connect, which is all that `Way::Connect` leads to:
/// its `exec`, the phone's own address and the relay. Not until what it is
/// asked to run is sealed with a key of the two devices (`require_key`): its
/// relay could answer instead of the phone, with a key of its own, show this
/// computer what it likes and read what is typed. By adb, there is nobody in
/// between.
pub const CONNECT: bool = false;

/// Why there is no picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// It does not answer, or never was there.
    Away,
    /// It is there, but Shizuku is not running on it.
    Shizuku,
    /// Closed by the person, here.
    Stopped,
    /// Anything else, for the log.
    Failed(String),
}

impl<E: std::fmt::Display> From<E> for Trouble {
    fn from(e: E) -> Self {
        Trouble::Failed(e.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// The device's id in Lume Connect.
    Connect(String),
    /// Its serial in adb.
    Adb(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phone {
    pub name: String,
    pub way: Way,
}

/// What was asked for on the command line.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Wanted {
    /// The phone of the shell's settings, else the first one there is.
    Any,
    Device(String),
    Serial(String),
}

fn setting(settings: &Value, key: &str) -> Option<String> {
    settings.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// What to call the phone before it answers.
pub fn expected_name(wanted: &Wanted) -> String {
    let settings = lume_ui::theme::settings().unwrap_or_default();
    let known = match wanted {
        Wanted::Any => setting(&settings, "phone_name"),
        Wanted::Device(id) => ["phone", "tablet"]
            .iter()
            .find(|kind| setting(&settings, &format!("{kind}_device_id")).as_ref() == Some(id))
            .and_then(|kind| setting(&settings, &format!("{kind}_name"))),
        Wanted::Serial(_) => None,
    };
    known.unwrap_or_else(|| "phone".to_string())
}

/// The phone of the settings when none was named.
pub fn meant(wanted: &Wanted) -> Wanted {
    let named = || setting(&lume_ui::theme::settings()?, "phone_device_id");
    match wanted {
        Wanted::Any => named().map_or(Wanted::Any, Wanted::Device),
        _ => wanted.clone(),
    }
}

/// Who is meant, if it is there.
pub fn find(wanted: &Wanted) -> Result<Phone, Trouble> {
    if let Wanted::Serial(serial) = wanted {
        return adb_phone(Some(serial));
    }
    if !CONNECT {
        return by_name(wanted);
    }
    let status = match ask(json!({"cmd": "status"}), Duration::from_secs(2)) {
        Ok(status) => status,
        // No Lume Connect here: what is plugged in.
        Err(e) if *wanted == Wanted::Any => {
            log::info!("no lumed ({e}): trying adb");
            return adb_phone(None);
        }
        Err(e) => return Err(Trouble::Failed(e)),
    };
    let settings = lume_ui::theme::settings().unwrap_or_default();
    let id = match wanted {
        Wanted::Device(id) => Some(id.clone()),
        _ => setting(&settings, "phone_device_id"),
    };
    choose(&status, id.as_deref()).ok_or(Trouble::Away)
}

/// `id`, or the first Android device, a phone before a tablet.
fn choose(status: &Value, id: Option<&str>) -> Option<Phone> {
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let online: Vec<(String, String)> = status
        .get("online")?
        .as_array()?
        .iter()
        .filter(|p| text(p, "role") == "android")
        .map(|p| (text(p, "device_id"), text(p, "name")))
        .collect();
    let is_tablet = |(id, name): &&(String, String)| format!("{id} {name}").to_lowercase().contains("tab");
    let (id, name) = match id {
        Some(id) => online.iter().find(|p| p.0 == id)?,
        None => online.iter().find(|p| !is_tablet(p)).or(online.first())?,
    };
    let name = if name.is_empty() { id } else { name };
    Some(Phone { name: name.clone(), way: Way::Connect(id.clone()) })
}

fn adb_phone(serial: Option<&str>) -> Result<Phone, Trouble> {
    let out = Command::new("adb").args(["devices", "-l"]).stdin(Stdio::null()).output();
    let out = out.map_err(|_| Trouble::Away)?;
    adb_choose(&String::from_utf8_lossy(&out.stdout), serial).ok_or(Trouble::Away)
}

/// The one that was asked for, among those of adb: by the name it goes by in
/// the settings, which is what it calls itself.
fn by_name(wanted: &Wanted) -> Result<Phone, Trouble> {
    let out = Command::new("adb").args(["devices", "-l"]).stdin(Stdio::null()).output();
    let list = out.map_err(|_| Trouble::Away)?;
    let mut there = Vec::new();
    for serial in ready(&String::from_utf8_lossy(&list.stdout)) {
        let Ok(phone) = adb_phone(Some(&serial)) else { continue };
        let own = phone.run("settings get global device_name", Duration::from_secs(5)).unwrap_or_default();
        let own = own.trim();
        there.push(if own.is_empty() || own == "null" { phone } else { Phone { name: own.to_string(), ..phone } });
    }
    let known = match meant(wanted) {
        Wanted::Any => None,
        wanted => Some(expected_name(&wanted)),
    };
    let names = there.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
    called(there, known.as_deref()).ok_or_else(|| {
        log::info!("no {} by adb, only: {names}", known.as_deref().unwrap_or("phone"));
        Trouble::Away
    })
}

/// Those that let us in, one on the cable before one on the network.
fn ready(devices: &str) -> Vec<String> {
    let mut all: Vec<String> = devices
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let (serial, state) = (words.next()?, words.next()?);
            (state == "device").then(|| serial.to_string())
        })
        .collect();
    all.sort_by_key(|serial| serial.contains([':', '_']));
    all
}

/// Never another one than `known`: "Galaxy S22 Ultra" is "Galaxy S22 Ultra of
/// Ana", too, but no tablet.
fn called(there: Vec<Phone>, known: Option<&str>) -> Option<Phone> {
    let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let known = known.map(plain);
    there.into_iter().find(|phone| {
        let own = plain(&phone.name);
        known.as_ref().is_none_or(|known| !known.is_empty() && own.contains(known.as_str()))
    })
}

fn adb_choose(devices: &str, serial: Option<&str>) -> Option<Phone> {
    devices.lines().skip(1).find_map(|line| {
        let mut words = line.split_whitespace();
        let (id, state) = (words.next()?, words.next()?);
        if state != "device" || serial.is_some_and(|s| s != id) {
            return None;
        }
        let model = words.find_map(|w| w.strip_prefix("model:")).unwrap_or(id);
        Some(Phone { name: model.replace('_', " "), way: Way::Adb(id.to_string()) })
    })
}

impl Phone {
    /// Runs a shell command there and gives back what it printed.
    pub fn run(&self, command: &str, patience: Duration) -> Result<String, Trouble> {
        match &self.way {
            Way::Connect(id) => {
                let request = json!({
                    "cmd": "exec", "device": id, "command": command, "timeout_ms": patience.as_millis() as u64,
                });
                // It waits a little longer than the phone does.
                let data = ask(request, patience + Duration::from_secs(5)).map_err(Trouble::Failed)?;
                printed(&data)
            }
            Way::Adb(serial) => {
                let out = Command::new("adb")
                    .args(["-s", serial, "shell", command])
                    .stdin(Stdio::null())
                    .output()?;
                if !out.status.success() {
                    return Err(Trouble::Failed(String::from_utf8_lossy(&out.stderr).trim().to_string()));
                }
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            }
        }
    }
}

/// What a command printed. The app tells a failure in the text, too.
fn printed(data: &Value) -> Result<String, Trouble> {
    let out = data.get("stdout").and_then(Value::as_str).unwrap_or_default();
    let ok = data.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if ok && !out.starts_with("ERROR:") && !out.starts_with("EXIT=") {
        return Ok(out.to_string());
    }
    if out.contains("Shizuku") {
        return Err(Trouble::Shizuku);
    }
    Err(Trouble::Failed(out.trim().to_string()))
}

/// One request to lumed, over its socket: what is asked is on no command line.
fn ask(request: Value, patience: Duration) -> Result<Value, String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or("no XDG_RUNTIME_DIR")?;
    let mut sock = UnixStream::connect(PathBuf::from(dir).join("lume-connect.sock")).map_err(|e| e.to_string())?;
    sock.set_read_timeout(Some(patience)).map_err(|e| e.to_string())?;
    writeln!(sock, "{request}").map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(sock).read_line(&mut line).map_err(|e| e.to_string())?;
    let answer: Value = serde_json::from_str(&line).map_err(|e| format!("lumed's answer: {e}"))?;
    if answer.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(answer.get("data").cloned().unwrap_or_default());
    }
    Err(answer.get("error").and_then(Value::as_str).unwrap_or("lumed said no").to_string())
}

/// Where the relay is and its token, for a phone that is on another network.
pub fn relay() -> Option<(String, String)> {
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(".config/lume-connect");
    let env = std::fs::read_to_string(dir.join("env")).ok()?;
    let value = |key: &str| {
        env.lines().find_map(|line| {
            let line = line.trim();
            let value = line.strip_prefix("export ").unwrap_or(line).strip_prefix(key)?.strip_prefix('=')?;
            let value = value.trim().trim_matches(['"', '\'']);
            (!value.is_empty()).then(|| value.to_string())
        })
    };
    let token = value("LUME_TOKEN_FILE").map_or_else(|| dir.join("token"), PathBuf::from);
    let token = std::fs::read_to_string(token).ok()?.trim().to_string();
    let url = value("LUME_RELAY_URL")?;
    if !is_plain_url(&url) {
        log::warn!("LUME_RELAY_URL is no wss:// address");
        return None;
    }
    Some((url, token))
}

/// It goes on a command line of the phone: nothing in it is a shell's. And the
/// token goes there: in the clear only to this computer.
fn is_plain_url(url: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-._~:/?=&%[]@".contains(c);
    let rest = url.strip_prefix("wss://").or_else(|| {
        let rest = url.strip_prefix("ws://")?;
        let host = rest.split(['/', '?']).next()?;
        let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
        ["127.0.0.1", "localhost", "[::1]"].contains(&name).then_some(rest)
    });
    rest.is_some_and(|rest| !rest.is_empty() && rest.chars().all(plain))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relay_is_an_address_and_no_command() {
        for good in ["wss://relay.example.com:8443/lume?a=b", "ws://127.0.0.1:4799", "ws://localhost/ws", "ws://[::1]:80"] {
            assert!(is_plain_url(good), "{good}");
        }
        for bad in ["ws://relay.example.com/", "ws://127.0.0.1.example.com", "ws://127.0.0.1@example.com:1", "wss://", "https://a.b", "wss://a'$(id)'", "wss://a b", "wss://a;id", "wss://a\nid"] {
            assert!(!is_plain_url(bad), "{bad}");
        }
    }

    #[test]
    fn the_phone_asked_for_is_never_another_one() {
        let status = json!({"online": [
            {"device_id": "desk", "name": "gr08", "role": "desktop"},
            {"device_id": "tab", "name": "Tab S7", "role": "android"},
            {"device_id": "s22", "name": "Galaxy S22 Ultra", "role": "android"},
        ]});
        let id = |id| choose(&status, id).map(|p| p.way);
        assert_eq!(id(None), Some(Way::Connect("s22".into())));
        assert_eq!(id(Some("tab")), Some(Way::Connect("tab".into())));
        // Away: not the one that happens to be there.
        assert_eq!(id(Some("moto")), None);
        assert_eq!(id(Some("desk")), None);
    }

    #[test]
    fn adb_takes_the_serial_asked_for() {
        let list = "List of devices attached\n\
            R9 device usb:1-2 product:gts7 model:SM_T735 device:gts7\n\
            X1 unauthorized usb:1-3\n\
            emulator-5554 device product:sdk model:sdk_gphone64 device:emu\n\n";
        assert_eq!(adb_choose(list, None).unwrap().name, "SM T735");
        assert_eq!(adb_choose(list, Some("emulator-5554")).unwrap().name, "sdk gphone64");
        assert_eq!(adb_choose(list, Some("X1")), None);
        assert_eq!(adb_choose("List of devices attached\n", None), None);
    }

    #[test]
    fn by_adb_the_phone_asked_for_is_never_another_one() {
        let list = "List of devices attached\n\
            192.168.0.7:5555 device product:b0q model:SM_S908E\n\
            X1 unauthorized usb:1-3\n\
            R9 device usb:1-2 product:b0q model:SM_S908E\n\n";
        assert_eq!(ready(list), ["R9", "192.168.0.7:5555"]);
        assert!(ready("List of devices attached\n\n").is_empty());

        let there = || {
            [("T1", "Tab S7 Lite"), ("R9", "Galaxy S22 Ultra of Ana")]
                .map(|(serial, name)| Phone { name: name.into(), way: Way::Adb(serial.into()) })
                .to_vec()
        };
        let serial = |known| called(there(), known).map(|p| p.way);
        assert_eq!(serial(Some("Galaxy S22 Ultra")), Some(Way::Adb("R9".into())));
        assert_eq!(serial(Some("Tab-S7-Lite")), Some(Way::Adb("T1".into())));
        assert_eq!(serial(Some("moto g")), None);
        assert_eq!(serial(Some("")), None);
        // Nobody said which.
        assert_eq!(serial(None), Some(Way::Adb("T1".into())));
    }

    #[test]
    fn a_failure_told_in_the_text_is_one() {
        let said = |ok: bool, out: &str| printed(&json!({"ok": ok, "stdout": out}));
        assert_eq!(said(true, "fine"), Ok("fine".into()));
        assert_eq!(said(false, "ERROR: Shizuku is not ready (STOPPED)"), Err(Trouble::Shizuku));
        assert_eq!(said(true, "EXIT=1\nno"), Err(Trouble::Failed("EXIT=1\nno".into())));
        assert_eq!(said(true, "ERROR: x"), Err(Trouble::Failed("ERROR: x".into())));
    }
}
