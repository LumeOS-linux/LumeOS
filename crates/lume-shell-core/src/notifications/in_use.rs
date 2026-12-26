//! What is in use between this computer and a phone or a tablet: Sidecar,
//! Phone Mirroring and Universal Control. Each has one notification for as
//! long as it lasts, with a «Turn Off», and it goes by itself.
//!
//! Each tells of itself in a file in `$XDG_RUNTIME_DIR`, with the process that
//! wrote it: one that died is in use no more. [`Watch`] is what is shown of
//! it, with no clock and no files, and [`read`], [`turn_off`] and [`turn_on`]
//! are the rest.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::{AppInfo, Hint, Notification};
use crate::universal;

/// How long it is out of use before it is said to be: a Wi-Fi that falls and
/// comes back says nothing.
const GONE: Duration = Duration::from_secs(8);
/// One back sooner than this is in the list again, but not over the work.
const BACK: Duration = Duration::from_secs(600);
/// How long it has to be out of use after «Turn Off».
const ENDS: Duration = Duration::from_secs(10);
/// How long it says that it did not end.
const STUCK: Duration = Duration::from_secs(60);
/// How often who died is looked for, while something is in use: that is told
/// by no file.
const ALIVE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Sidecar,
    Mirror,
    Universal,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Sidecar, Kind::Mirror, Kind::Universal];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Sidecar => "Sidecar",
            Kind::Mirror => "Phone Mirroring",
            Kind::Universal => "Universal Control",
        }
    }

    /// Of its group in the list: nobody else's.
    fn key(self) -> &'static str {
        match self {
            Kind::Sidecar => "in-use:sidecar",
            Kind::Mirror => "in-use:mirror",
            Kind::Universal => "in-use:universal",
        }
    }
}

/// Whether a group of the list is the shell's own.
pub fn is_own_key(key: &str) -> bool {
    key.starts_with("in-use:") || key.starts_with("turned-off:")
}

/// The key of the button that only says that it is being turned off.
pub const WAITS: &str = "turning-off";

/// What a notification of the shell's own is about. No program can send one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Own {
    /// In use: it stays until that is over.
    InUse(Kind),
    /// Universal Control was turned off for these devices (their serials):
    /// its button turns it on again.
    TurnedOff(Vec<String>),
    /// It was turned off on this device: the same.
    Paused(Device),
}

/// The way to a device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Way {
    Cable,
    Wifi,
    Bluetooth,
    Wireless,
    #[default]
    Unknown,
}

impl Way {
    fn of(word: &str) -> Way {
        match word {
            "usb" | "cable" => Way::Cable,
            "wifi" => Way::Wifi,
            "bt" | "bluetooth" => Way::Bluetooth,
            "wireless" => Way::Wireless,
            _ => Way::Unknown,
        }
    }

    fn name(self) -> Option<&'static str> {
        match self {
            Way::Cable => Some("Cable"),
            Way::Wifi => Some("Wi-Fi"),
            Way::Bluetooth => Some("Bluetooth"),
            Way::Wireless => Some("Wireless"),
            Way::Unknown => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Device {
    /// Who it is to who ends it: a pairing id (Sidecar), a serial (Universal
    /// Control), the process of its window (Phone Mirroring).
    pub id: String,
    pub name: String,
    pub way: Way,
}

impl Device {
    fn called(&self) -> &str {
        if self.name.trim().is_empty() { "Android device" } else { self.name.trim() }
    }

    fn told(&self, now: Now) -> String {
        let name = self.called();
        if now == Now::Away {
            return format!("{name} · Reconnecting…");
        }
        self.way.name().map_or_else(|| name.to_string(), |way| format!("{name} · {way}"))
    }
}

pub type Seen = BTreeMap<Kind, Vec<Device>>;

/// One in use, as it is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InUse {
    pub kind: Kind,
    pub devices: Vec<Device>,
    /// It was here a moment ago: in the list only.
    pub quiet: bool,
    pub now: Now,
}

/// How it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Now {
    #[default]
    On,
    /// Out of reach for a moment.
    Away,
    /// «Turn Off» was pressed.
    Ending,
    /// And it did not end.
    Stuck,
}

impl InUse {
    pub(super) fn notification(&self) -> Notification {
        let name = self.kind.name();
        let own = Own::InUse(self.kind);
        let mut n = local(own, self.kind.key(), format!("{name} is on"));
        n.body = self.devices.iter().map(|d| d.told(self.now)).collect::<Vec<_>>().join("\n");
        if self.now == Now::Stuck {
            let on = self.devices.first().map_or("the device", Device::called);
            n.summary = format!("Couldn’t turn off {name}");
            n.body = format!("It did not answer. Turn it off on {on}.");
        }
        let (key, label) = if self.now == Now::Ending { (WAITS, "Turning Off…") } else { ("turn-off", "Turn Off") };
        n.actions = vec![(key.into(), label.into())];
        n
    }
}

/// What was turned off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended(pub Kind, pub Vec<Device>);

impl Ended {
    /// What there is to say of it: how Universal Control is turned on again,
    /// for that is not where it was turned off.
    pub(super) fn notification(&self) -> Option<Notification> {
        let Ended(Kind::Universal, devices) = self else { return None };
        let ids = devices.iter().map(|d| d.id.clone()).collect();
        let mut n = local(Own::TurnedOff(ids), "turned-off:universal", "Universal Control is off".into());
        n.body = "Its place beside your screens is kept. It is also in Settings > Displays.".into();
        n.actions = vec![("turn-on".into(), "Turn On".into())];
        Some(n)
    }
}

/// Universal Control was paused on `device`: in the list only, for that was
/// done with the device in the hand.
fn paused(device: Device) -> Notification {
    let body = format!("Paused on {}.", device.called());
    let mut n = local(Own::Paused(device), "turned-off:universal", "Universal Control is paused".into());
    n.body = body;
    n.actions = vec![("turn-on".into(), "Turn On".into())];
    n.hints.insert("x-lume-quiet".into(), Hint::Bool(true));
    n
}

/// «Turn On» of `own` did nothing: it says so, and can be pressed again.
fn still_off(own: Own) -> Notification {
    let body = match &own {
        Own::Paused(device) => format!("{} did not answer. Turn it on there.", device.called()),
        _ => "Try it in Settings > Displays.".into(),
    };
    let mut n = local(own, "turned-off:universal", "Couldn’t turn on Universal Control".into());
    n.body = body;
    n.actions = vec![("turn-on".into(), "Turn On".into())];
    n
}

fn local(own: Own, key: &str, summary: String) -> Notification {
    Notification {
        summary,
        resident: true,
        expire_timeout: -1,
        own: Some(own),
        app: AppInfo { key: key.into(), name: "System".into(), ..AppInfo::default() },
        ..Notification::default()
    }
}

#[derive(Debug)]
struct Kept {
    devices: Vec<Device>,
    quiet: bool,
    /// Out of use since.
    gone: Option<Instant>,
    /// «Turn Off» was pressed at.
    ending: Option<Instant>,
    /// What was to end it did all it had to.
    done: bool,
    /// It did nothing: known since.
    stuck: Option<Instant>,
}

#[derive(Debug, Default)]
pub struct Watch {
    /// What was in use before we looked is no news.
    looked: bool,
    kept: BTreeMap<Kind, Kept>,
    /// Those that ended by themselves, and when.
    left: BTreeMap<Kind, Instant>,
    /// Those where Universal Control is paused.
    paused: Vec<Device>,
}

impl Watch {
    /// What is in use now, at `now`.
    pub fn see(&mut self, seen: &Seen, now: Instant) -> Vec<Ended> {
        let mut ended = Vec::new();
        let is_first = !std::mem::replace(&mut self.looked, true);
        for kind in Kind::ALL {
            let here = seen.get(&kind).filter(|d| !d.is_empty());
            let Some(kept) = self.kept.get_mut(&kind) else {
                if let Some(devices) = here {
                    let quiet = self.left.remove(&kind).is_some_and(|at| now.duration_since(at) < BACK) || is_first;
                    self.kept.insert(kind, Kept { devices: devices.clone(), quiet, gone: None, ending: None, done: false, stuck: None });
                }
                continue;
            };
            kept.stuck.take_if(|at| now.duration_since(*at) >= STUCK);
            if (here.is_some() || !kept.done) && kept.ending.take_if(|at| now.duration_since(*at) >= ENDS).is_some() {
                kept.stuck = Some(now);
            }
            if let Some(devices) = here {
                kept.gone = None;
                // Asked to end, they go one by one: all of them are what
                // «Turn On» brings back.
                if kept.ending.is_none() {
                    kept.devices.clone_from(devices);
                }
                continue;
            }
            let since = *kept.gone.get_or_insert(now);
            let asked = kept.ending.is_some();
            // Out of reach is not turned off: that is known when it was done.
            // The window of a phone says «Reconnect» once its connection is gone.
            // And one that was paused is not to be waited for.
            let is_told = kind == Kind::Mirror || kept.devices.iter().all(|d| self.paused.iter().any(|p| p.id == d.id));
            let is_over = if asked { kept.done } else { is_told || now.duration_since(since) >= GONE };
            if !is_over {
                continue;
            }
            let Some(kept) = self.kept.remove(&kind) else { continue };
            if asked {
                ended.push(Ended(kind, kept.devices));
            } else {
                self.left.insert(kind, now);
            }
        }
        ended
    }

    /// What there is to say of the devices where it is paused: of each, once,
    /// until it is on or off again. One out of reach is as it was. Before the
    /// first [`Watch::see`], which comes after this, it is no news.
    pub fn see_paused(&mut self, now: Vec<Device>, over: &[String]) -> Vec<Notification> {
        self.paused.retain(|p| !over.contains(&p.id));
        let mut said = Vec::new();
        for device in now {
            if self.paused.iter().any(|p| p.id == device.id) {
                continue;
            }
            self.paused.push(device.clone());
            if self.looked {
                said.push(paused(device));
            }
        }
        said
    }

    /// «Turn Off»: what is to be told to end. Once.
    pub fn end(&mut self, kind: Kind, now: Instant) -> Option<Vec<Device>> {
        let kept = self.kept.get_mut(&kind).filter(|k| k.ending.is_none())?;
        (kept.ending, kept.done, kept.stuck) = (Some(now), false, None);
        Some(kept.devices.clone())
    }

    /// What came of [`turn_off`].
    pub fn done(&mut self, kind: Kind, well: bool, now: Instant) {
        let Some(kept) = self.kept.get_mut(&kind).filter(|k| k.ending.is_some()) else { return };
        if well {
            kept.done = true;
        } else {
            (kept.ending, kept.stuck) = (None, Some(now));
        }
    }

    pub fn shown(&self) -> Vec<InUse> {
        self.kept
            .iter()
            .map(|(kind, k)| {
                // Only this one comes back by itself: the others ended.
                let away = *kind == Kind::Universal && k.gone.is_some();
                let now = match (k.ending, k.stuck, away) {
                    (Some(_), ..) => Now::Ending,
                    (_, Some(_), _) => Now::Stuck,
                    (.., true) => Now::Away,
                    _ => Now::On,
                };
                InUse { kind: *kind, devices: k.devices.clone(), quiet: k.quiet, now }
            })
            .collect()
    }

    /// When to look again though no file changed; None: not at all.
    pub fn next(&self, now: Instant) -> Option<Instant> {
        let of = |k: &Kept| [k.gone.map(|at| at + GONE), k.ending.map(|at| at + ENDS), k.stuck.map(|at| at + STUCK)];
        let first = self.kept.values().flat_map(of).flatten().filter(|at| *at > now).min();
        (!self.kept.is_empty()).then(|| first.map_or(now + ALIVE, |at| at.min(now + ALIVE)))
    }
}

// ===== the files =====

pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).map_or_else(std::env::temp_dir, PathBuf::from)
}

/// The folders whose files tell of it.
pub fn folders(run: &Path) -> [PathBuf; 3] {
    ["lume-sidecar", "lume-mirror", "lume-universal"].map(|dir| run.join(dir))
}

/// Tells `touch` of every change in them. The bar is often there before who
/// writes in them, and makes them as they would: `lume-comp` puts no socket in
/// a folder that others can open.
pub fn watch(run: &Path, touch: &tokio::sync::mpsc::UnboundedSender<()>) {
    use std::os::unix::fs::DirBuilderExt;
    for dir in folders(run) {
        if let Err(err) = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir) {
            log::warn!("in use: {}: {err}", dir.display());
        }
        tokio::spawn(crate::file_watch::watch_dir_to_channel("in use", dir, touch.clone(), || ()));
    }
}

/// What the files tell.
pub struct Found {
    pub seen: Seen,
    /// Where Universal Control is paused, and where it is not: on, or off.
    pub paused: Vec<Device>,
    pub over: Vec<String>,
}

pub fn read(run: &Path) -> Found {
    use universal::UniState::{Active, Off};
    let config = universal::Config::read();
    let state = universal::State::load(&run.join("lume-universal/state.json")).ok().filter(universal::State::current).unwrap_or_default();
    Found {
        seen: Seen::from([(Kind::Sidecar, sidecar(run)), (Kind::Mirror, mirror(run)), (Kind::Universal, linked(&state, &config))]),
        paused: of(state.devices.iter().filter(|d| paused_there(d)), &config),
        over: state.devices.iter().filter(|d| matches!(d.state, Active | Off)).map(|d| d.serial.clone()).collect(),
    }
}

/// `lume-sidecar`'s sessions (its `presence.rs`), one for each device.
fn sidecar(run: &Path) -> Vec<Device> {
    #[derive(Deserialize)]
    struct Sessions {
        pid: u32,
        sessions: Vec<Session>,
    }
    #[derive(Deserialize)]
    struct Session {
        device_id: String,
        #[serde(default)]
        device_name: String,
        #[serde(default)]
        origin: String,
    }
    let read = || {
        let raw = std::fs::read(run.join("lume-sidecar/sessions.json")).ok()?;
        serde_json::from_slice::<Sessions>(&raw).ok().filter(|s| alive(s.pid))
    };
    let mut out: Vec<Device> = Vec::new();
    for s in read().map(|s| s.sessions).unwrap_or_default() {
        if !out.iter().any(|d| d.id == s.device_id) {
            out.push(Device { way: Way::of(&s.origin), id: s.device_id, name: s.device_name });
        }
    }
    out
}

/// Turned off on the device itself: `lumed` waits.
fn paused_there(d: &universal::DevState) -> bool {
    d.state == universal::UniState::Idle && d.detail == universal::PAUSED_THERE
}

/// The devices the pointer crosses to now, by the names they have in Settings.
fn linked(state: &universal::State, config: &universal::Config) -> Vec<Device> {
    of(state.devices.iter().filter(|d| d.state == universal::UniState::Active), config)
}

fn of<'a>(devices: impl Iterator<Item = &'a universal::DevState>, config: &universal::Config) -> Vec<Device> {
    devices
        .map(|d| {
            let name = config.devices.iter().find(|c| c.serial == d.serial).map_or_else(String::new, |c| c.name.clone());
            Device { id: d.serial.clone(), name, way: Way::of(&d.link) }
        })
        .collect()
}

/// The phones that show here: `lume-mirror/<pid>.json` for each, and a
/// `<pid>.lock` that its process holds as long as it lives.
fn mirror(run: &Path) -> Vec<Device> {
    #[derive(Deserialize)]
    struct Shown {
        name: String,
        #[serde(default)]
        way: String,
    }
    let dir = run.join("lume-mirror");
    let mut out = Vec::new();
    for file in std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|f| f.path()) {
        let Some(pid) = file.file_stem().and_then(|s| s.to_str()?.parse::<u32>().ok()) else { continue };
        if file.extension().is_none_or(|e| e != "json") || !held(&dir.join(format!("{pid}.lock"))) {
            continue;
        }
        let shown = std::fs::read(&file).ok().and_then(|raw| serde_json::from_slice::<Shown>(&raw).ok());
        if let Some(shown) = shown {
            out.push(Device { id: pid.to_string(), name: shown.name, way: Way::of(&shown.way) });
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Whether somebody has the lock of `path`.
fn held(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else { return false };
    matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock))
}

fn alive(pid: u32) -> bool {
    // SAFETY: kill(2) with signal 0 only checks the pid.
    pid != 0 && i32::try_from(pid).is_ok_and(|p| unsafe { libc::kill(p, 0) } == 0)
}

// ===== turning it off, and on =====

/// Asks `kind` to end for `devices`: whether it did is told by its file.
/// `false`: not all of them could be asked. Blocks: not on the thread of the
/// interface.
pub fn turn_off(run: &Path, kind: Kind, devices: &[Device]) -> bool {
    let done = match kind {
        Kind::Sidecar => each(devices, |d| stop_sidecar(&d.id)),
        Kind::Mirror => each(devices, |d| close_mirror(run, &d.id)),
        Kind::Universal => {
            let ids: Vec<String> = devices.iter().map(|d| d.id.clone()).collect();
            set_linked(&universal::default_path(), &ids, false)
        }
    };
    if let Err(e) = done {
        log::warn!("turning off {}: {e}", kind.name());
        return false;
    }
    true
}

/// All of them, whatever becomes of one; the last error there was.
fn each(devices: &[Device], ask: impl Fn(&Device) -> io::Result<()>) -> io::Result<()> {
    let mut done = Ok(());
    for device in devices {
        if let Err(e) = ask(device) {
            done = Err(e);
        }
    }
    done
}

/// Universal Control again, for the devices `own` is of. What did not go is
/// given back as what there is to say. Blocks.
pub fn turn_on(own: Own) -> Option<Notification> {
    let done = match &own {
        Own::InUse(_) => Ok(()),
        Own::TurnedOff(serials) => set_linked(&universal::default_path(), serials, true),
        // It may have been turned off here since.
        Own::Paused(d) => set_linked(&universal::default_path(), std::slice::from_ref(&d.id), true).and_then(|()| universal::resume(&d.id)),
    };
    let e = done.err()?;
    log::warn!("turning on Universal Control: {e}");
    Some(still_off(own))
}

/// As the switch of Settings > Displays: where each device sits is kept.
fn set_linked(path: &Path, serials: &[String], on: bool) -> io::Result<()> {
    let mut config = universal::Config::load(path)?;
    if relink(&mut config, serials, on) {
        config.save(path)?;
        universal::reload_lumed();
    }
    Ok(())
}

fn relink(config: &mut universal::Config, serials: &[String], on: bool) -> bool {
    let (from, to) = if on { (universal::Mode::Off, universal::Mode::Universal) } else { (universal::Mode::Universal, universal::Mode::Off) };
    let mut any = false;
    for d in config.devices.iter_mut().filter(|d| d.mode == from && serials.contains(&d.serial)) {
        d.mode = to;
        any = true;
    }
    any
}

/// The app in the device ends the session, as with its own button (`lumed`'s
/// `sidecar_stop`, the one of `lume-ctl`).
fn stop_sidecar(device: &str) -> io::Result<()> {
    let ask = serde_json::json!({ "cmd": "sidecar_stop", "device": device, "session_id": null, "reason": "turned off on the computer" });
    universal::ask_lumed(&ask, ENDS)
}

/// Its window closes, as with its own ×: it says goodbye to the phone, whose
/// screen lights again. With no window it is told to end.
fn close_mirror(run: &Path, id: &str) -> io::Result<()> {
    use lume_wm::{WmAction, lume_comp};
    let Ok(pid) = id.parse::<u32>() else { return Ok(()) };
    let windows = lume_comp::snapshot_blocking().map(|state| state.windows).unwrap_or_default();
    let mut closed = false;
    for window in windows.into_iter().filter(|w| w.pid == pid) {
        match lume_comp::send_action_blocking(WmAction::CloseWindow { id: window.id }) {
            Ok(()) => closed = true,
            Err(e) => log::warn!("closing Phone Mirroring: {e}"),
        }
    }
    if !closed && held(&run.join(format!("lume-mirror/{pid}.lock"))) {
        // SAFETY: plain kill(2), on the process that holds the lock.
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, way: Way) -> Device {
        Device { id: name.to_lowercase(), name: name.into(), way }
    }

    fn seen(kind: Kind, devices: &[Device]) -> Seen {
        Seen::from([(kind, devices.to_vec())])
    }

    fn after(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    /// One that found nothing in use when it started.
    fn looked() -> Watch {
        let mut w = Watch::default();
        w.see(&Seen::new(), Instant::now());
        w
    }

    #[test]
    fn what_was_in_use_when_the_bar_starts_is_no_news() {
        let (mut w, t) = (Watch::default(), Instant::now());
        w.see(&seen(Kind::Sidecar, &[device("Tab S7", Way::Cable)]), t);
        assert!(w.shown()[0].quiet);
    }

    /// Out of reach when it is pressed: off only once that is written.
    #[test]
    fn it_is_not_said_to_be_off_before_it_was_turned_off() {
        let (mut w, t) = (looked(), Instant::now());
        w.see(&seen(Kind::Universal, &[device("S22", Way::Wifi)]), t);
        w.see(&Seen::new(), t + after(1));
        w.end(Kind::Universal, t + after(2));
        assert!(w.see(&Seen::new(), t + after(3)).is_empty());
        assert_eq!(w.shown()[0].now, Now::Ending);
        w.done(Kind::Universal, false, t + after(3));
        assert!(w.see(&Seen::new(), t + after(3)).is_empty());
        assert_eq!(w.shown()[0].now, Now::Stuck);
        w.end(Kind::Universal, t + after(4));
        w.done(Kind::Universal, true, t + after(4));
        assert_eq!(w.see(&Seen::new(), t + after(4)).len(), 1);
        assert!(w.shown().is_empty());
    }

    #[test]
    fn one_that_cannot_be_asked_keeps_nobody_from_it() {
        let asked = std::cell::RefCell::new(Vec::new());
        let all = [device("A", Way::Wifi), device("B", Way::Wifi)];
        let done = each(&all, |d| {
            asked.borrow_mut().push(d.id.clone());
            if d.id == "a" { Err(io::Error::other("no")) } else { Ok(()) }
        });
        assert!(done.is_err());
        assert_eq!(*asked.borrow(), ["a", "b"]);
        assert!(each(&all, |_| Ok(())).is_ok());
    }

    #[test]
    fn a_wifi_that_falls_and_comes_back_says_nothing() {
        let (mut w, t) = (looked(), Instant::now());
        let s22 = [device("S22 Ultra", Way::Wifi)];
        assert_eq!(w.next(t), None, "nothing in use: no timer");
        assert!(w.see(&seen(Kind::Universal, &s22), t).is_empty());
        let shown = w.shown();
        assert_eq!(shown.len(), 1);
        assert!(!shown[0].quiet);
        assert!(w.see(&Seen::new(), t + after(1)).is_empty());
        assert_eq!(w.shown().len(), 1, "still on for a moment");
        assert_eq!(w.shown()[0].notification().body, "S22 Ultra · Reconnecting…");
        w.see(&seen(Kind::Universal, &s22), t + after(6));
        assert_eq!(w.shown(), shown);
        w.see(&Seen::new(), t + after(7));
        w.see(&Seen::new(), t + after(14));
        assert_eq!(w.shown().len(), 1, "counted from the last time it went");
        w.see(&Seen::new(), t + after(15));
        assert!(w.shown().is_empty());
        assert_eq!(w.next(t + after(15)), None);
        // Back soon: in the list only. Long after: told again.
        w.see(&seen(Kind::Universal, &s22), t + after(60));
        assert!(w.shown()[0].quiet);
        w.see(&Seen::new(), t + after(70));
        w.see(&Seen::new(), t + after(80));
        w.see(&seen(Kind::Universal, &s22), t + after(80 + 601));
        assert!(!w.shown()[0].quiet);
    }

    #[test]
    fn turned_off_it_goes_at_once_or_says_that_it_did_not() {
        let (mut w, t) = (looked(), Instant::now());
        let tab = [device("Tab S7", Way::Cable)];
        w.see(&seen(Kind::Sidecar, &tab), t);
        assert_eq!(w.end(Kind::Mirror, t), None, "not in use");
        assert_eq!(w.end(Kind::Sidecar, t).as_deref(), Some(&tab[..]));
        assert_eq!(w.end(Kind::Sidecar, t), None, "asked already");
        let n = w.shown()[0].notification();
        assert_eq!(n.button_actions(), [(WAITS, "Turning Off…")]);
        w.done(Kind::Sidecar, true, t + after(1));
        let ended = w.see(&Seen::new(), t + after(1));
        assert_eq!(ended, [Ended(Kind::Sidecar, tab.to_vec())]);
        assert!(w.shown().is_empty() && ended[0].notification().is_none());
        // One that stays: told once, and it may be asked again.
        w.see(&seen(Kind::Sidecar, &tab), t + after(20));
        assert!(!w.shown()[0].quiet, "it was turned off by hand, not lost");
        w.end(Kind::Sidecar, t + after(20));
        assert!(w.see(&seen(Kind::Sidecar, &tab), t + after(29)).is_empty());
        assert_eq!(w.shown()[0].now, Now::Ending);
        assert!(w.see(&seen(Kind::Sidecar, &tab), t + after(30)).is_empty());
        let n = w.shown()[0].notification();
        assert_eq!((n.summary.as_str(), n.body.as_str()), ("Couldn’t turn off Sidecar", "It did not answer. Turn it off on Tab S7."));
        assert_eq!(n.button_actions(), [("turn-off", "Turn Off")]);
        assert!(w.end(Kind::Sidecar, t + after(31)).is_some());
        w.done(Kind::Sidecar, false, t + after(32));
        w.see(&seen(Kind::Sidecar, &tab), t + after(33));
        assert_eq!(w.shown()[0].now, Now::Stuck);
        w.see(&seen(Kind::Sidecar, &tab), t + after(92));
        assert_eq!(w.shown()[0].now, Now::On, "where and how is what it says again");
    }

    /// Turned off on the phone, it is no Wi-Fi that fell.
    #[test]
    fn one_that_was_ended_there_goes_at_once() {
        let (mut w, t) = (looked(), Instant::now());
        let s22 = [device("S22", Way::Wifi)];
        w.see(&seen(Kind::Universal, &s22), t);
        w.see_paused(s22.to_vec(), &[]);
        assert!(w.see(&Seen::new(), t + after(1)).is_empty());
        assert!(w.shown().is_empty());
        w.see_paused(Vec::new(), &["s22".into()]);
        w.see(&seen(Kind::Universal, &s22), t + after(30));
        assert!(w.shown()[0].quiet);
        // It is no word on another one that is out of reach.
        w.see_paused(vec![device("Tab", Way::Cable)], &[]);
        w.see(&Seen::new(), t + after(31));
        assert_eq!(w.shown().len(), 1);
        w.see(&Seen::new(), t + after(39));
        assert!(w.shown().is_empty());
        // And a phone that no longer shows here is that.
        w.see(&seen(Kind::Mirror, &s22), t + after(40));
        w.see(&Seen::new(), t + after(41));
        assert!(w.shown().iter().all(|u| u.kind != Kind::Mirror));
        let state = |state: &str, detail: &str| -> universal::DevState { serde_json::from_str(&format!(r#"{{"serial":"A","state":"{state}","detail":"{detail}"}}"#)).unwrap() };
        assert!(paused_there(&state("idle", "paused on the device")));
        assert!(!paused_there(&state("idle", "not reachable")) && !paused_there(&state("off", "")));
    }

    #[test]
    fn each_device_that_is_paused_is_told_of_once_and_can_be_turned_on() {
        let s22 = device("S22 Ultra", Way::Wifi);
        assert!(Watch::default().see_paused(vec![s22.clone()], &[]).is_empty(), "it was so when the bar started");
        let mut w = looked();
        let said = w.see_paused(vec![s22.clone()], &[]);
        assert_eq!((said.len(), said[0].body.as_str()), (1, "Paused on S22 Ultra."));
        assert_eq!(said[0].button_actions(), [("turn-on", "Turn On")]);
        assert!(said[0].hint_bool("x-lume-quiet"));
        // Out of reach and back, or `lumed` anew: said already.
        assert!(w.see_paused(Vec::new(), &[]).is_empty());
        assert!(w.see_paused(vec![s22.clone()], &[]).is_empty());
        w.see_paused(Vec::new(), std::slice::from_ref(&s22.id));
        assert_eq!(w.see_paused(vec![s22.clone()], &[]).len(), 1);
        let n = still_off(Own::Paused(s22));
        assert_eq!(n.body, "S22 Ultra did not answer. Turn it on there.");
        assert_eq!(n.button_actions(), [("turn-on", "Turn On")]);
    }

    #[test]
    fn two_that_go_one_by_one_are_both_turned_on_again() {
        let (mut w, t) = (looked(), Instant::now());
        let both = [device("S22", Way::Wifi), device("Tab", Way::Cable)];
        w.see(&seen(Kind::Universal, &both), t);
        w.end(Kind::Universal, t);
        assert!(w.see(&seen(Kind::Universal, &both[1..]), t + after(1)).is_empty());
        w.done(Kind::Universal, true, t + after(2));
        let ended = w.see(&Seen::new(), t + after(2));
        let n = ended[0].notification().unwrap();
        assert_eq!(n.own, Some(Own::TurnedOff(vec!["s22".into(), "tab".into()])));
        assert_eq!(n.button_actions(), [("turn-on", "Turn On")]);
    }

    #[test]
    fn it_says_what_is_on_where_and_by_which_way() {
        let of = |devices: Vec<Device>| InUse { kind: Kind::Universal, devices, quiet: false, now: Now::On }.notification();
        let n = of(vec![device("S22 Ultra", Way::Wifi)]);
        assert_eq!((n.summary.as_str(), n.body.as_str()), ("Universal Control is on", "S22 Ultra · Wi-Fi"));
        assert_eq!(n.button_actions(), [("turn-off", "Turn Off")]);
        let n = of(vec![device("S22 Ultra", Way::Cable), Device::default()]);
        assert_eq!(n.body, "S22 Ultra · Cable\nAndroid device");
        assert_eq!(Way::of("bt").name(), Some("Bluetooth"));
    }

    #[tokio::test]
    async fn the_folders_it_makes_are_closed_to_others() {
        use std::os::unix::fs::PermissionsExt;
        let run = std::env::temp_dir().join(format!("lume-in-use-made-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&run);
        std::fs::create_dir(&run).unwrap();
        let (touch, mut touched) = tokio::sync::mpsc::unbounded_channel();
        watch(&run, &touch);
        // Each says so once, when it is being watched.
        for _ in 0..3 {
            tokio::time::timeout(Duration::from_secs(5), touched.recv()).await.unwrap().unwrap();
        }
        for dir in folders(&run) {
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{} is {mode:o}", dir.display());
        }
        // And they are watched.
        std::fs::write(run.join("lume-sidecar/sessions.json"), "{}").unwrap();
        tokio::time::timeout(Duration::from_secs(5), touched.recv()).await.unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&run);
    }

    #[test]
    fn who_died_is_in_use_no_more() {
        let run = std::env::temp_dir().join(format!("lume-in-use-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&run);
        for dir in folders(&run) {
            std::fs::create_dir_all(dir).unwrap();
        }
        let sessions = |pid: u32| {
            let s = r#"{"id":1,"device_id":"tab","device_name":"Tab S7","mode":"extend","origin":"usb","addr":"::1","since":0}"#;
            std::fs::write(run.join("lume-sidecar/sessions.json"), format!(r#"{{"v":1,"pid":{pid},"port":4785,"sessions":[{s},{s}]}}"#)).unwrap();
        };
        sessions(std::process::id());
        assert_eq!(sidecar(&run), [Device { id: "tab".into(), name: "Tab S7".into(), way: Way::Cable }]);
        sessions(u32::MAX);
        assert!(sidecar(&run).is_empty());

        std::fs::write(run.join("lume-mirror/77.json"), r#"{"name":"S22 Ultra","way":"wireless"}"#).unwrap();
        std::fs::write(run.join("lume-mirror/77.json.new"), "{").unwrap();
        assert!(mirror(&run).is_empty(), "nobody has its lock");
        let lock = std::fs::File::create(run.join("lume-mirror/77.lock")).unwrap();
        lock.lock().unwrap();
        assert_eq!(mirror(&run), [Device { id: "77".into(), name: "S22 Ultra".into(), way: Way::Wireless }]);
        drop(lock);
        assert!(mirror(&run).is_empty());
        let _ = std::fs::remove_dir_all(&run);
    }

    #[test]
    fn only_the_devices_the_pointer_crosses_to_are_in_use() {
        let state: universal::State = serde_json::from_str(
            r#"{"v":1,"pid":1,"devices":[{"serial":"A","state":"active","link":"wifi"},{"serial":"B","state":"idle","link":"usb"},{"serial":"C","state":"paused_sidecar"}]}"#,
        )
        .unwrap();
        let config: universal::Config = serde_json::from_str(r#"{"devices":[{"serial":"A","name":"S22 Ultra","output":"DP-2","edge":"left"}]}"#).unwrap();
        assert_eq!(linked(&state, &config), [Device { id: "A".into(), name: "S22 Ultra".into(), way: Way::Wifi }]);
    }

    /// Off and on again, the file is as it was: where each one sits is kept,
    /// and one that was off already stays so.
    #[test]
    fn turning_universal_control_off_keeps_where_the_devices_are() {
        let raw = r#"{"devices":[{"serial":"A","name":"S22","mode":"universal","links":[{"output":"DP-2","edge":"left","start":45.8},{"output":"eDP-1","edge":"top"}],"resist":24},{"serial":"B","mode":"off","output":"DP-2","edge":"right"}],"more":1}"#;
        let was: universal::Config = serde_json::from_str(raw).unwrap();
        let (mut config, all) = (was.clone(), ["A".to_string(), "B".to_string()]);
        let asked = &all[..1];
        assert!(relink(&mut config, asked, false));
        assert!(config.crossing().is_empty());
        assert_eq!(config.devices[0].links, was.devices[0].links);
        assert!(!relink(&mut config, asked, false), "nothing to write twice");
        assert!(relink(&mut config, asked, true));
        assert_eq!(config, was);
    }
}
