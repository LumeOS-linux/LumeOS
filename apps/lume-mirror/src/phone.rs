//! Which phone, and how to run something on it: through adb where it is plugged
//! in, and else through Lume Connect (`lumed`, which reaches it over the network
//! or its relay, with Shizuku at the other end).
//!
//! By adb there is nobody in between. By Lume Connect there is its relay, which
//! could answer instead of the phone, show this computer what it likes and read
//! what is typed: so nothing is asked of a `lumed` that does not seal it with
//! the key of the two devices ([`SEAL`]), nothing goes there without
//! `require_key`, and no answer counts that was not sealed.
//!
//! A phone is opened if it is the one the person picked, or goes by the name
//! the settings have for it. In doubt the person is asked ([`Trouble::Choose`]).

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// What `lumed` says in its status when it seals what is run on a phone. One
/// from before would run it in the open, whatever is asked of it.
const SEAL: u64 = 1;
/// How much longer than the command itself `lumed` may take: it has to open the
/// seal, wake the shell there and give up.
const SEALS: Duration = Duration::from_secs(30);

/// Why there is no picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// It does not answer, or never was there.
    Away,
    /// It is there, but Shizuku is not running on it.
    Shizuku,
    /// It is there, but has no key of the two devices: the cable brings it.
    NoKey,
    /// Whoever answered did not prove to be the phone.
    Unproven,
    /// There are some, but which it is only the person knows.
    Choose(Vec<There>),
    /// Closed by the person, here.
    Stopped,
    /// And there, on the phone.
    TurnedOff,
    /// The relay's allowance ran out while it was live: it goes on, but lighter.
    Spent,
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

impl Way {
    /// In a word, which has nothing of the phone's in it.
    pub fn kind(&self) -> &'static str {
        match self {
            Way::Adb(serial) if !is_on_network(serial) => "cable",
            _ => "wireless",
        }
    }
}

/// An address, or the name of a service: no serial of the cable has these.
fn is_on_network(serial: &str) -> bool {
    serial.contains([':', '_'])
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

/// What to call the phone before it answers, and to nobody but the person.
pub fn expected_name(wanted: &Wanted) -> String {
    known_name(wanted).unwrap_or_else(|| "phone".to_string())
}

/// The name the settings have for it.
fn known_name(wanted: &Wanted) -> Option<String> {
    name_in(&lume_ui::theme::settings()?, wanted)
}

fn name_in(settings: &Value, wanted: &Wanted) -> Option<String> {
    match wanted {
        Wanted::Any => setting(settings, "phone_name"),
        Wanted::Device(id) => {
            let mut kinds = ["phone", "tablet"].into_iter();
            let kind = kinds.find(|kind| setting(settings, &format!("{kind}_device_id")).as_ref() == Some(id))?;
            setting(settings, &format!("{kind}_name"))
        }
        Wanted::Serial(_) => None,
    }
}

/// The phone of the settings when none was named.
pub fn meant(wanted: &Wanted) -> Wanted {
    let named = || setting(&lume_ui::theme::settings()?, "phone_device_id");
    match wanted {
        Wanted::Any => named().map_or(Wanted::Any, Wanted::Device),
        _ => wanted.clone(),
    }
}

/// Who is meant, if it is there: on its cable, or else by Lume Connect.
pub fn find(wanted: &Wanted, how: &Pick) -> Result<Phone, Trouble> {
    if let Wanted::Serial(serial) = wanted {
        return adb_phone(Some(serial));
    }
    let plugged = by_adb(wanted, how);
    // To choose from there are those of adb.
    if *how != Pick::Usual || plugged.is_ok() {
        return plugged;
    }
    let Wanted::Device(id) = meant(wanted) else { return plugged };
    let status = match ask(&json!({"cmd": "status"}), Duration::from_secs(2)) {
        Ok(status) => status,
        Err(e) => {
            log::info!("no lumed: {e:?}");
            return plugged;
        }
    };
    by_connect(&status, &id, plugged)
}

/// `id`, if `lumed` has it and seals what goes there. Else what there is to
/// say of the cable.
fn by_connect(status: &Value, id: &str, plugged: Result<Phone, Trouble>) -> Result<Phone, Trouble> {
    if status.get("exec_seal").and_then(Value::as_u64) != Some(SEAL) {
        log::info!("lumed does not seal what is run on the phone: only by its cable");
        return plugged;
    }
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let online = status.get("online").and_then(Value::as_array);
    let Some(it) = online.and_then(|all| all.iter().find(|p| text(p, "device_id") == id && text(p, "role") == "android"))
    else {
        return plugged;
    };
    let state = status.get("keys").and_then(|keys| keys.get(id)?.get("state")?.as_str());
    if state != Some("keyed") {
        return if plugged == Err(Trouble::Away) { Err(Trouble::NoKey) } else { plugged };
    }
    let name = Some(text(it, "name")).filter(|name| !name.is_empty());
    Ok(Phone { name: name.unwrap_or_else(|| id.to_string()), way: Way::Connect(id.to_string()) })
}

fn adb_phone(serial: Option<&str>) -> Result<Phone, Trouble> {
    let list = adb(None, &["devices", "-l"], LISTS).map_err(|_| Trouble::Away)?;
    adb_choose(&list, serial).ok_or(Trouble::Away)
}

/// One of those of adb. Its serial is no one's to read: it is in no log.
#[derive(Clone, PartialEq, Eq)]
pub struct There {
    pub name: String,
    pub model: String,
    /// The phone's own, which is the same over the cable and the network.
    pub id: String,
    way: Way,
}

#[cfg(test)]
impl There {
    pub fn new(name: &str, model: &str, id: &str) -> There {
        There { name: name.into(), model: model.into(), id: id.into(), way: Way::Adb(id.into()) }
    }
}

impl std::fmt::Debug for There {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.name, self.model)
    }
}

/// How to come by the phone.
#[derive(Clone, PartialEq, Eq)]
pub enum Pick {
    /// The one that was picked before, or the only one that goes by its name.
    Usual,
    /// None, but say which there are.
    Ask,
    /// This one, by [`There::id`].
    This(String),
}

/// One of adb's, or [`Trouble::Choose`]: never one that only may be it.
fn by_adb(wanted: &Wanted, how: &Pick) -> Result<Phone, Trouble> {
    let list = adb(None, &["devices", "-l"], LISTS).map_err(|_| Trouble::Away)?;
    let mut there: Vec<There> = Vec::new();
    for serial in ready(&list) {
        const WHO: &str = "getprop ro.serialno; getprop ro.product.model; settings get global device_name";
        match adb(Some(&serial), &["shell", WHO], ANSWERS) {
            Ok(said) => there.push(who(&serial, &said)),
            Err(_) => log::warn!("a phone on adb does not say who it is"),
        }
    }
    let kept = match how {
        Pick::This(id) => Some(id.clone()),
        _ => kept(wanted),
    };
    choose_there(there, *how == Pick::Ask, kept.as_deref(), known_name(wanted).as_deref())
}

/// What it says of itself, a line each: its serial, its model and its name.
fn who(serial: &str, said: &str) -> There {
    let mut lines = said.lines().map(str::trim);
    let mut line = || lines.next().filter(|l| !l.is_empty() && *l != "null").map(str::to_string);
    let (id, model, name) = (line(), line(), line());
    let model = model.unwrap_or_else(|| "Android".into());
    There {
        name: name.unwrap_or_else(|| model.clone()),
        model,
        id: id.unwrap_or_else(|| serial.into()),
        way: Way::Adb(serial.into()),
    }
}

/// `kept` is the one that was picked before: then no other one. Else the only
/// one that goes by `name`, all of it: "Galaxy S22" is no "Galaxy S22 Ultra".
fn choose_there(mut there: Vec<There>, ask: bool, kept: Option<&str>, name: Option<&str>) -> Result<Phone, Trouble> {
    // The same one on the network, too: the cable is before it.
    let mut seen = std::collections::HashSet::new();
    there.retain(|t| seen.insert(t.id.clone()));
    if there.is_empty() {
        return Err(Trouble::Away);
    }
    let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let name = name.map(plain).filter(|name| !name.is_empty());
    let is_it = |t: &&There| match kept {
        Some(kept) => t.id == kept,
        None => name.as_ref().is_some_and(|name| plain(&t.name) == *name || plain(&t.model) == *name),
    };
    let mut found = there.iter().filter(|t| !ask && is_it(t));
    if let (Some(it), None) = (found.next(), found.next()) {
        return Ok(Phone { name: it.name.clone(), way: it.way.clone() });
    }
    Err(Trouble::Choose(there))
}

// ---- The one that was picked --------------------------------------------------

/// Where it is kept, by what was asked for.
fn kept_path() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME").filter(|dir| !dir.is_empty()).map(PathBuf::from);
    let state = state.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    Some(state.join("lumeos/phone-mirror.json"))
}

fn key(wanted: &Wanted) -> Option<String> {
    match meant(wanted) {
        Wanted::Any => Some("phone".into()),
        Wanted::Device(id) => Some(format!("device {id}")),
        Wanted::Serial(_) => None,
    }
}

fn all_kept(path: &Path) -> serde_json::Map<String, Value> {
    let read = || serde_json::from_slice(&std::fs::read(path).ok()?).ok();
    read().unwrap_or_default()
}

/// The one that was picked for `wanted`.
pub fn kept(wanted: &Wanted) -> Option<String> {
    all_kept(&kept_path()?).get(&key(wanted)?)?.as_str().map(str::to_string)
}

/// Picked by the person: from here on it is the one, and no other.
pub fn keep(wanted: &Wanted, id: &str) {
    let (Some(path), Some(key)) = (kept_path(), key(wanted)) else { return };
    if let Err(e) = keep_at(&path, key, id) {
        log::warn!("{}: {e}", path.display());
    }
}

/// Of the phone that was picked, or else of what was asked for: another one
/// that comes to be it has a size of its own.
fn size_key(wanted: &Wanted) -> Option<String> {
    let id = match wanted {
        Wanted::Serial(serial) => Some(serial.clone()),
        _ => kept(wanted).or_else(|| key(wanted)),
    };
    id.map(|id| format!("size {id}"))
}

/// The shape and size its window had.
pub fn last_size(wanted: &Wanted) -> Option<((u32, u32), f32)> {
    read_size(all_kept(&kept_path()?).get(&size_key(wanted)?)?)
}

fn read_size(size: &Value) -> Option<((u32, u32), f32)> {
    let side = |i: usize| size.get(i)?.as_u64().and_then(|v| u32::try_from(v).ok()).filter(|v| (1..=16384).contains(v));
    let zoom = size.get(2)?.as_f64().filter(|z| z.is_finite() && *z > 0.0)?;
    Some(((side(0)?, side(1)?), zoom as f32))
}

/// For the next time, if it is another one.
pub fn note_size(wanted: &Wanted, (w, h): (u32, u32), zoom: f32) {
    let (Some(path), Some(key)) = (kept_path(), size_key(wanted)) else { return };
    let size = json!([w, h, zoom]);
    if all_kept(&path).get(&key) == Some(&size) {
        return;
    }
    if let Err(e) = keep_at(&path, key, size) {
        log::warn!("{}: {e}", path.display());
    }
}

fn keep_at(path: &Path, key: String, what: impl Into<Value>) -> std::io::Result<()> {
    let mut all = all_kept(path);
    all.insert(key, what.into());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let new = path.with_extension(format!("{}.new", std::process::id()));
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&new)?;
    file.write_all(Value::from(all).to_string().as_bytes())?;
    std::fs::rename(&new, path)
}

// ---- adb ----------------------------------------------------------------------

/// How long adb may take to list the phones: it may have to start its server.
const LISTS: Duration = Duration::from_secs(10);
/// And one of them to say who it is.
const ANSWERS: Duration = Duration::from_secs(5);

/// What adb printed. One that hangs is given up after `patience`. The serial is
/// on no command line, where every program could read it.
pub fn adb(serial: Option<&str>, args: &[&str], patience: Duration) -> Result<String, Trouble> {
    told("adb", serial, args, patience)
}

fn told(program: &str, serial: Option<&str>, args: &[&str], patience: Duration) -> Result<String, Trouble> {
    let mut command = Command::new(program);
    command.args(args).envs(serial.map(|serial| ("ANDROID_SERIAL", serial)));
    let out = output(&mut command, patience).map_err(|e| Trouble::Failed(format!("adb: {e}")))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let mut why = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if is_gone(&why) {
        return Err(Trouble::Away);
    }
    // It is read in the log.
    if let Some(serial) = serial {
        why = why.replace(serial, "the phone");
    }
    Err(Trouble::Failed(why))
}

/// Whether adb itself says that the phone is not there (anymore), and not a
/// program on it. One that is unplugged while something runs says nothing.
fn is_gone(why: &str) -> bool {
    let ours = |line: &str| line.starts_with("adb: ") || line.starts_with("error: ");
    let gone = |line: &str| ["not found", "offline", "no devices", "closed", "unauthorized"].iter().any(|s| line.contains(s));
    why.is_empty() || why.lines().any(|line| ours(line) && gone(line))
}

fn output(command: &mut Command, patience: Duration) -> std::io::Result<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let until = Instant::now() + patience;
    // On threads of their own: who writes much waits for its reader, and a
    // server it left behind may hold on to both.
    let read = |from: Option<Box<dyn Read + Send>>| {
        let (tell, told) = channel();
        std::thread::spawn(move || {
            let mut all = Vec::new();
            let read = from.map_or(Ok(0), |mut from| from.read_to_end(&mut all));
            // Nobody waits for it anymore.
            let _ = tell.send(read.map(|_| all));
        });
        told
    };
    let (out, err) = (read(child.stdout.take().map(|p| Box::new(p) as _)), read(child.stderr.take().map(|p| Box::new(p) as _)));
    let left = || until.saturating_duration_since(Instant::now());
    let late = |_| std::io::Error::from(std::io::ErrorKind::TimedOut);
    let mut finish = || {
        let stdout = out.recv_timeout(left()).map_err(late)??;
        let stderr = err.recv_timeout(left()).map_err(late)??;
        while child.try_wait()?.is_none() {
            if left().is_zero() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok((stdout, stderr))
    };
    let done = finish();
    if done.is_err() {
        // It may have ended meanwhile.
        let _ = child.kill();
    }
    let status = child.wait()?;
    done.map(|(stdout, stderr)| Output { status, stdout, stderr })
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
    all.sort_by_key(|serial| is_on_network(serial));
    all
}

fn adb_choose(devices: &str, serial: Option<&str>) -> Option<Phone> {
    devices.lines().skip(1).find_map(|line| {
        let mut words = line.split_whitespace();
        let (id, state) = (words.next()?, words.next()?);
        if state != "device" || serial.is_some_and(|s| s != id) {
            return None;
        }
        // Its serial is no name: that is seen, and in the log.
        let model = words.find_map(|w| w.strip_prefix("model:")).unwrap_or("Android");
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
                    "require_key": true,
                });
                // Never again by itself, whatever is wrong: it may have run.
                printed(&ask(&request, patience + SEALS)?)
            }
            Way::Adb(serial) => adb(Some(serial), &["shell", command], patience),
        }
    }
}

/// What a command printed, if it came back sealed. The app tells a failure in
/// the text, too.
fn printed(data: &Value) -> Result<String, Trouble> {
    if data.get("sealed").and_then(Value::as_bool) != Some(true) {
        return Err(Trouble::Unproven);
    }
    let text = |key: &str| data.get(key).and_then(Value::as_str).unwrap_or_default();
    let (out, error) = (text("stdout"), text("error"));
    let ok = data.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if ok && !out.starts_with("ERROR:") && !out.starts_with("EXIT=") {
        return Ok(out.to_string());
    }
    if out.contains("Shizuku") || error.contains("shell_unavailable") {
        return Err(Trouble::Shizuku);
    }
    Err(Trouble::Failed([out.trim(), error].join(" ").trim().to_string()))
}

/// One request to lumed, over its socket: what is asked is on no command line.
fn ask(request: &Value, patience: Duration) -> Result<Value, Trouble> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or("no XDG_RUNTIME_DIR")?;
    let mut sock = UnixStream::connect(PathBuf::from(dir).join("lume-connect.sock"))?;
    sock.set_read_timeout(Some(patience))?;
    writeln!(sock, "{request}")?;
    let mut line = String::new();
    BufReader::new(sock).read_line(&mut line)?;
    answered(serde_json::from_str(&line)?)
}

fn answered(mut answer: Value) -> Result<Value, Trouble> {
    if answer.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(answer.get_mut("data").map(Value::take).unwrap_or_default());
    }
    match answer.get("code").and_then(Value::as_str) {
        Some("no_pair_key") => Err(Trouble::NoKey),
        // It proved the key before anything was sent: after that an answer was lost, and no more.
        Some("seal_failed") if answer.get("sent").and_then(Value::as_bool) != Some(true) => Err(Trouble::Unproven),
        _ => Err(Trouble::Failed(answer.get("error").and_then(Value::as_str).unwrap_or("lumed said no").into())),
    }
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
    fn by_lume_connect_only_the_one_asked_for_with_its_key_from_a_lumed_that_seals() {
        let status = json!({
            "exec_seal": 1,
            "online": [
                {"device_id": "desk", "name": "gr08", "role": "desktop"},
                {"device_id": "tab", "name": "Tab S7", "role": "android"},
                {"device_id": "s22", "name": "Galaxy S22 Ultra", "role": "android"},
            ],
            "keys": {
                "desk": {"state": "keyed", "pending": false},
                "s22": {"state": "keyed", "pending": false},
                "tab": {"state": "old", "pending": false},
                "moto": {"state": "keyed", "pending": false},
            },
        });
        let away = || Err(Trouble::Away);
        let by = |status: &Value, id| by_connect(status, id, away()).map(|p| p.way);
        assert_eq!(by(&status, "s22"), Ok(Way::Connect("s22".into())));
        assert_eq!(by(&status, "tab"), Err(Trouble::NoKey));
        // Not there, or no phone: not one that happens to be.
        assert_eq!((by(&status, "moto"), by(&status, "desk")), (Err(Trouble::Away), Err(Trouble::Away)));

        let with = |key: &str, value: Value| {
            let mut status = status.clone();
            status[key] = value;
            status
        };
        // It would run in the open there.
        for seal in [json!(null), json!(0), json!(2), json!("1"), json!(true)] {
            assert_eq!(by(&with("exec_seal", seal.clone()), "s22"), Err(Trouble::Away), "{seal}");
        }
        for keys in [json!(null), json!({}), json!({"s22": "keyed"}), json!({"s22": {"state": "closed"}}), json!({"s22": {"state": "KEYED"}})] {
            assert_eq!(by(&with("keys", keys.clone()), "s22"), Err(Trouble::NoKey), "{keys}");
        }
        // Others are plugged in: they can be chosen where this one cannot be had.
        let others = || Err(Trouble::Choose(vec![There::new("Tab S7", "SM-T735", "T7")]));
        assert_eq!(by_connect(&status, "tab", others()), others());
        assert!(by_connect(&status, "s22", others()).is_ok());
    }

    #[test]
    fn what_lumed_refuses_says_what_is_missing() {
        let said = |answer| answered(answer);
        assert_eq!(said(json!({"ok": true, "data": {"a": 1}})), Ok(json!({"a": 1})));
        assert_eq!(said(json!({"ok": false, "code": "no_pair_key", "error": "x", "sent": false})), Err(Trouble::NoKey));
        assert_eq!(said(json!({"ok": false, "code": "seal_failed", "error": "x", "sent": false})), Err(Trouble::Unproven));
        assert_eq!(said(json!({"ok": false, "code": "seal_failed", "error": "x"})), Err(Trouble::Unproven));
        assert_eq!(said(json!({"ok": false, "code": "seal_failed", "error": "x", "sent": true})), Err(Trouble::Failed("x".into())));
        assert_eq!(said(json!({"ok": false, "error": "x"})), Err(Trouble::Failed("x".into())));
        assert_eq!(said(json!({})), Err(Trouble::Failed("lumed said no".into())));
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
        let bare = "List of devices attached\nR5CT10ABCDE device usb:1-2\n";
        assert_eq!(adb_choose(bare, Some("R5CT10ABCDE")).unwrap().name, "Android");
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

        let two = who("R9", "R9\nSM-S908E\nGalaxy S22 Ultra\n");
        assert_eq!((two.id.as_str(), two.model.as_str(), two.name.as_str()), ("R9", "SM-S908E", "Galaxy S22 Ultra"));
        // One that says nothing is no "phone".
        let mute = who("X", "\nnull\n");
        assert_eq!((mute.id.as_str(), mute.name.as_str()), ("X", "Android"));
    }

    #[test]
    fn only_the_one_that_is_it_is_opened() {
        let one = |serial: &str, id: &str, model: &str, name: &str| who(serial, &format!("{id}\n{model}\n{name}\n"));
        let ultra = one("R9", "R9", "SM-S908E", "Galaxy S22 Ultra");
        let air = one("192.168.0.7:5555", "R9", "SM-S908E", "Galaxy S22 Ultra");
        let twin = one("T7", "T7", "SM-S908E", "Galaxy S22 Ultra");
        let small = one("Z3", "Z3", "SM-S901E", "Galaxy S22");
        let emulator = one("emulator-5554", "EMU", "sdk_gphone64_x86_64", "null");
        let open = |there: &[&There], ask, kept, name| {
            choose_there(there.iter().map(|t| (*t).clone()).collect(), ask, kept, name).map(|p| p.way)
        };
        let adb = |serial: &str| Ok(Way::Adb(serial.into()));
        let choose = |there: &[&There]| Err(Trouble::Choose(there.iter().map(|t| (*t).clone()).collect()));

        // All of its name, or of its model.
        assert_eq!(open(&[&ultra, &small], false, None, Some("Galaxy S22")), adb("Z3"));
        assert_eq!(open(&[&ultra, &small], false, None, Some("galaxy-s22 ultra")), adb("R9"));
        assert_eq!(open(&[&ultra, &small], false, None, Some("SM-S901E")), adb("Z3"));
        assert_eq!(open(&[&ultra], false, None, Some("Galaxy S22")), choose(&[&ultra]));
        // Two of a name; the same one twice is one, on the cable.
        assert_eq!(open(&[&ultra, &twin], false, None, Some("Galaxy S22 Ultra")), choose(&[&ultra, &twin]));
        assert_eq!(open(&[&ultra, &air], false, None, Some("Galaxy S22 Ultra")), adb("R9"));
        // Nobody knows its name: no other one instead, whatever it is called.
        for name in [None, Some(""), Some("phone")] {
            assert_eq!(open(&[&emulator], false, None, name), choose(&[&emulator]));
        }
        // The one that was picked, whatever its name is, and no other.
        assert_eq!(open(&[&ultra, &twin], false, Some("T7"), None), adb("T7"));
        assert_eq!(open(&[&ultra], false, Some("T7"), Some("Galaxy S22 Ultra")), choose(&[&ultra]));
        assert_eq!(open(&[&ultra], true, Some("R9"), None), choose(&[&ultra]));
        assert_eq!(open(&[], false, Some("R9"), None), Err(Trouble::Away));
        assert_eq!(open(&[], true, None, None), Err(Trouble::Away));

        // Its serial is told to nobody.
        assert_eq!(format!("{:?}", Trouble::Choose(vec![ultra])), "Choose([Galaxy S22 Ultra (SM-S908E)])");
    }

    #[test]
    fn a_device_without_a_name_has_none() {
        let settings = json!({"phone_device_id": "s22", "phone_name": "", "tablet_device_id": "tab", "tablet_name": "Tab S7"});
        let name = |id: &str| name_in(&settings, &Wanted::Device(id.into()));
        assert_eq!(name("tab").as_deref(), Some("Tab S7"));
        assert_eq!((name("s22"), name("moto"), name_in(&settings, &Wanted::Any)), (None, None, None));
    }

    #[test]
    fn a_size_is_read_as_it_was_written_or_not_at_all() {
        assert_eq!(read_size(&json!([1440, 3088, 1.75])), Some(((1440, 3088), 1.75)));
        for bad in [json!("R9"), json!([1440, 3088]), json!([0, 3088, 1.0]), json!([1440, 99999, 1.0]), json!([1440, 3088, -1.0]), json!([1440, 3088, "1"])] {
            assert_eq!(read_size(&bad), None, "{bad}");
        }
    }

    #[test]
    fn the_one_that_was_picked_is_kept_for_what_was_asked_for() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lume-mirror-kept-{}", std::process::id()));
        let path = dir.join("lumeos/phone-mirror.json");
        keep_at(&path, "device s22".into(), "R9").unwrap();
        keep_at(&path, "device tab".into(), "T1").unwrap();
        keep_at(&path, "device s22".into(), "Z3").unwrap();
        let all = all_kept(&path);
        assert_eq!((all["device s22"].as_str(), all["device tab"].as_str(), all.len()), (Some("Z3"), Some("T1"), 2));
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::write(&path, "no json").unwrap();
        assert!(all_kept(&path).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_phone_that_is_unplugged_is_away_and_a_failure_on_it_is_not() {
        for gone in ["", "adb: device 'R9' not found", "error: device offline", "adb: no devices/emulators found", "error: closed"] {
            assert!(is_gone(gone), "{gone}");
        }
        for there in ["/system/bin/sh: app_process: not found", "sha256sum: no such file", "adb: error: cannot bind listener"] {
            assert!(!is_gone(there), "{there}");
        }
    }

    #[test]
    fn the_serial_goes_by_the_environment_and_on_no_command_line() {
        // In adb's place, one that says what it was given, and fails if asked to.
        let adb = |serial, script: &str| told("sh", serial, &["-c", script], Duration::from_secs(20));
        let given = "echo \"[$ANDROID_SERIAL]\"; tr '\\0' ' ' </proc/$$/cmdline";
        let said = adb(Some("R5CT10ABCDE"), given).unwrap();
        let (serial, line) = said.split_once('\n').unwrap();
        assert_eq!(serial, "[R5CT10ABCDE]");
        assert!(line.starts_with("sh -c ") && !line.contains("R5CT10ABCDE") && !line.contains(" -s "), "{line}");
        // Nor in what is read in the log.
        let failed = adb(Some("R5CT10ABCDE"), "echo \"no way to $ANDROID_SERIAL\" >&2; exit 1");
        assert_eq!(failed, Err(Trouble::Failed("no way to the phone".into())));
    }

    #[test]
    fn a_program_that_hangs_is_given_up() {
        let since = Instant::now();
        let late = output(Command::new("sleep").arg("20"), Duration::from_millis(150)).unwrap_err();
        assert_eq!(late.kind(), std::io::ErrorKind::TimedOut);
        // One that left another behind, which holds on to what it prints to.
        let late = output(Command::new("sh").args(["-c", "sleep 20 & echo there"]), Duration::from_millis(150)).unwrap_err();
        assert_eq!(late.kind(), std::io::ErrorKind::TimedOut);
        assert!(since.elapsed() < Duration::from_secs(5));
        let much = output(Command::new("sh").args(["-c", "head -c 300000 /dev/zero; echo no >&2; exit 3"]), Duration::from_secs(20)).unwrap();
        assert_eq!((much.stdout.len(), much.stderr.as_slice(), much.status.code()), (300_000, &b"no\n"[..], Some(3)));
    }

    #[test]
    fn a_failure_told_in_the_text_is_one() {
        let said = |ok: bool, out: &str| printed(&json!({"ok": ok, "stdout": out, "sealed": true}));
        assert_eq!(said(true, "fine"), Ok("fine".into()));
        assert_eq!(said(false, "ERROR: Shizuku is not ready (STOPPED)"), Err(Trouble::Shizuku));
        assert_eq!(said(true, "EXIT=1\nno"), Err(Trouble::Failed("EXIT=1\nno".into())));
        assert_eq!(said(true, "ERROR: x"), Err(Trouble::Failed("ERROR: x".into())));
        let slow = json!({"ok": false, "error": "shell_unavailable", "sealed": true});
        assert_eq!(printed(&slow), Err(Trouble::Shizuku));
    }

    #[test]
    fn an_answer_in_the_open_is_none() {
        for data in [json!({"ok": true, "stdout": "fine"}), json!({"ok": true, "stdout": "fine", "sealed": false}), json!({"ok": true, "stdout": "fine", "sealed": "true"})] {
            assert_eq!(printed(&data), Err(Trouble::Unproven), "{data}");
        }
    }
}
