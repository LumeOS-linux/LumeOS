//! Who may come in. Knowing the pairing token is not enough (the relay has it too): until the
//! pair has a key of its own, the desktop asks its user once for each new device and place: its
//! address on the home network or Tailscale, or its cable.
//!
//! The order is: the token is proved, then this, and only then does a connection change anything
//! (the choice of cable or Wi-Fi, the session that is on, the screen). A refused one changed
//! nothing.
//!
//! - A device let in is remembered for [`UNUSED_DAYS`] days without use, in `sidecar-known.json`
//!   (0600, no secret in it): by its address, or by the serial number of the phone on the cable. A
//!   file broken: nobody is known. The cable does not prove which program of the phone dialled: once
//!   its user let a phone in, any program on it that has the token comes in too.
//! - The connection waits a while for the answer, and an «Allow» makes it the session. The app
//!   gives up on one that waits longer than [`WAIT`], and dials again by itself for a time
//!   ([`APP_TRIES`]): each finds the same question. After that it is refused with what to do next,
//!   and an «Allow» still holds for its next try ([`PERMIT`]).
//! - One question at a time. After a no, or no answer, nobody is asked about for a while
//!   ([`WAITS`]); who is known still comes in, and the Settings open the question again for two
//!   minutes ([`Door::allow_new`]).
//! - Forgetting a device ends all it has here, at once ([`Door::forget`]).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::net::IpAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};
use tracing::{info, warn};

use crate::nets::Way;

const MINUTE: u64 = 60_000;
pub const UNUSED_DAYS: u64 = 30;
/// How long an «Allow» waits for the device to come back.
const PERMIT: u64 = 2 * MINUTE;
/// How long nobody is asked about after the first, second, third and later no in a row.
const WAITS: [u64; 4] = [MINUTE, 5 * MINUTE, 30 * MINUTE, 120 * MINUTE];
/// A no this long ago does not count for the next wait.
const FORGIVEN: u64 = 24 * 60 * MINUTE;
const ALLOW_NEW: u64 = 2 * MINUTE;
/// The question may take a minute; past this whoever asks is stuck.
const ANSWER_LIMIT: Duration = Duration::from_secs(65);
/// How long a connection waits for the answer: the app reads for 6 s at most.
const WAIT: Duration = Duration::from_secs(5);
/// How long the app dials again by itself ([`crate::protocol::ClientHello::waits_s`]): one that
/// does not say, and the longest that is believed.
const APP_TRIES: Duration = Duration::from_secs(15);
const APP_TRIES_MOST: Duration = Duration::from_secs(60);
/// Before its time is over it has to be told what to do next.
const LAST_WORD: Duration = Duration::from_millis(1500);
/// How long the connections of a forgotten device have to end.
const END_LIMIT: Duration = Duration::from_secs(3);
/// What `adb` said a moment ago holds: many connections at once ask it once.
const CABLES_HOLD: Duration = Duration::from_secs(1);
const MAX_KNOWN: usize = 64;
const MAX_NAME: usize = 40;
const MAX_ID: usize = 128;

/// Who is at the door: the device by the id it gives, where it dialled from and how it came in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub device_id: String,
    pub addr: IpAddr,
    pub way: Way,
}

/// What the user is asked. The name is the device's own word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub name: String,
    pub addr: IpAddr,
    pub way: Way,
}

/// The answers of the consent card. Only [`Answer::Allow`] is a yes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Allow,
    Deny,
    Timeout,
    Locked,
    Busy,
    /// Nothing here can ask safely.
    CannotAsk,
}

/// Asks the user.
pub type Asker =
    Arc<dyn Fn(Question) -> Pin<Box<dyn Future<Output = Answer> + Send>> + Send + Sync>;

/// Why a device did not come in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Allow,
    Unlock,
    No,
    CannotAsk,
    /// The question is on the screen: closed without a word, the app dials again.
    Waiting,
}

impl Why {
    /// What the device shows, in the language of this desktop.
    pub fn text(self) -> &'static str {
        self.text_in(portuguese())
    }

    fn text_in(self, pt: bool) -> &'static str {
        match (self, pt) {
            (Self::Allow | Self::Waiting, false) => "Allow this device on the computer, then open Sidecar again.",
            (Self::Allow | Self::Waiting, true) => "Permita este aparelho no computador e abra o Sidecar de novo.",
            (Self::Unlock, false) => "Unlock the computer, then open Sidecar again.",
            (Self::Unlock, true) => "Desbloqueie o computador e abra o Sidecar de novo.",
            (Self::No, false) => "The computer did not allow this device.",
            (Self::No, true) => "O computador não permitiu este aparelho.",
            (Self::CannotAsk, false) => "This computer can't ask yet: update LumeOS.",
            (Self::CannotAsk, true) => "Este computador ainda não sabe perguntar: atualize o LumeOS.",
        }
    }
}

/// The title of the notice on this desktop when it cannot ask.
pub fn notice_title() -> &'static str {
    if portuguese() { "Sidecar recusou um aparelho" } else { "Sidecar refused a device" }
}

fn app_tries(waits_s: Option<i64>) -> Duration {
    match waits_s.and_then(|s| u64::try_from(s).ok()) {
        None | Some(0) => APP_TRIES,
        Some(s) => Duration::from_secs(s).min(APP_TRIES_MOST),
    }
}

fn portuguese() -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .is_some_and(|v| v.starts_with("pt"))
}

/// `name` fit to be read by the user: one line, no control or direction marks, not long.
fn clean(name: &str) -> String {
    let direction = |c: char| {
        matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let plain: String = name
        .chars()
        .filter(|c| !direction(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(MAX_NAME).collect::<String>().trim_end().to_string()
}

#[derive(Debug, Clone, Copy)]
struct Now {
    /// Milliseconds since the boot, the time asleep included.
    boot: u64,
    /// Unix seconds.
    wall: u64,
}

impl Now {
    fn read() -> Self {
        Self {
            boot: boot_ms(),
            wall: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        }
    }
}

fn boot_ms() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a valid timespec to write to.
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &raw mut t) };
    t.tv_sec as u64 * 1000 + t.tv_nsec as u64 / 1_000_000
}

/// A device let in, and from where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    pub device_id: String,
    pub name: String,
    pub addr: IpAddr,
    pub way: Way,
    /// Of the phone on the cable it came through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// Unix seconds.
    pub last_seen: u64,
}

impl Known {
    fn is(&self, c: &Caller) -> bool {
        self.device_id == c.device_id && self.addr == c.addr && self.way == c.way
    }

    fn fresh(&self, wall: u64) -> bool {
        wall.saturating_sub(self.last_seen) <= UNUSED_DAYS * 86_400
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct List {
    v: u32,
    devices: Vec<Known>,
}

/// Whether there is an id to know it by.
fn nameable(device_id: &str) -> bool {
    !device_id.trim().is_empty() && device_id.len() <= MAX_ID
}

/// `sidecar-known.json`, next to `sidecar.json`.
pub fn known_path() -> Option<PathBuf> {
    Some(crate::lumecomp::sidecar_config_path()?.with_file_name("sidecar-known.json"))
}

/// The devices let in and not yet out of date.
pub fn known_in(path: &Path) -> Vec<Known> {
    let wall = Now::read().wall;
    read_known(path).devices.into_iter().filter(|k| k.fresh(wall)).collect()
}

fn read_known(path: &Path) -> List {
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return List { v: 1, ..List::default() },
        Err(e) => {
            warn!(error = %e, "the known Sidecar devices could not be read: nobody is known");
            return List::default();
        }
    };
    serde_json::from_slice(&raw).unwrap_or_else(|_| {
        warn!("the list of known Sidecar devices is broken: nobody is known");
        List::default()
    })
}

/// Writes the list whole. Only who holds the service's lock ([`crate::control`]) writes it.
fn write_known(path: &Path, list: &List) -> std::io::Result<()> {
    let raw = serde_json::to_vec_pretty(list).map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    // Left by one that died halfway. What is put there meanwhile is an error, never followed.
    let _ = std::fs::remove_file(&tmp);
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    out.write_all(&raw)?;
    out.sync_all()?;
    std::fs::rename(&tmp, path)
}

fn is_of(device_id: &str, addr: Option<IpAddr>, id: &str, at: IpAddr) -> bool {
    device_id == id && addr.is_none_or(|a| a.to_canonical() == at)
}

/// [`Door::forget`] with the service stopped (its lock held by the caller): only the list.
pub fn forget_in(path: &Path, device_id: &str, addr: Option<IpAddr>) -> std::io::Result<usize> {
    let mut list = read_known(path);
    let was = list.clone();
    let gone = list.forget(device_id, addr);
    if list != was {
        write_known(path, &list)?;
    }
    Ok(gone)
}

struct Permit {
    caller: Caller,
    serials: BTreeSet<String>,
    until: u64,
}

/// A connection that proved the token, from before the door to its end.
struct Live {
    caller: Caller,
    stop: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

#[derive(Clone)]
struct OnScreen {
    caller: Caller,
    since: tokio::time::Instant,
    answer: watch::Receiver<Option<Answer>>,
}

/// Everything here is decided under one lock, and nothing under it waits: not the disk, not `adb`.
#[derive(Default)]
struct State {
    list: List,
    live: BTreeMap<u64, Live>,
    next: u64,
    /// A question is on the screen.
    asked: Option<OnScreen>,
    /// Who it is about, until that device is forgotten: the answer is then of nobody.
    asking: Option<Caller>,
    /// Until when a no is not waited out, for one question.
    allow_new: u64,
    permits: Vec<Permit>,
    /// Noes in a row, and until when nobody is asked about.
    noes: usize,
    wait_until: u64,
    told: Option<u64>,
}

impl State {
    /// Whether `caller` is known or was just allowed; it is remembered from now.
    fn lets_in(&mut self, caller: &Caller, name: &str, serials: &BTreeSet<String>, now: Now) -> bool {
        let permit = self.permits.iter().position(|p| {
            p.until > now.boot && p.caller == *caller && (caller.way != Way::Cable || p.serials == *serials)
        });
        if permit.is_none() && !self.list.knows(caller, serials, now) {
            return false;
        }
        if let Some(i) = permit {
            self.permits.remove(i);
        }
        if caller.way == Way::Cable {
            for serial in serials {
                self.list.remember(caller, Some(serial), name, now);
            }
        } else {
            self.list.remember(caller, None, name, now);
        }
        true
    }
}

impl List {
    /// `caller`, by the cable of `serial` if it came by one, was let in now.
    fn remember(&mut self, caller: &Caller, serial: Option<&String>, name: &str, now: Now) {
        let same = |k: &Known| k.is(caller) && k.serial.as_ref() == serial;
        self.devices.retain(|k| k.fresh(now.wall) && !same(k));
        self.devices.push(Known {
            device_id: caller.device_id.clone(),
            name: clean(name),
            addr: caller.addr,
            way: caller.way,
            serial: serial.cloned(),
            last_seen: now.wall,
        });
        // The longest unused go first.
        self.devices.sort_by_key(|k| std::cmp::Reverse(k.last_seen));
        self.devices.truncate(MAX_KNOWN);
    }

    /// Whether `caller` was let in from where it is. The loopback does not tell which phone of two
    /// on a cable dialled: it has to have been let in through each.
    fn knows(&self, caller: &Caller, serials: &BTreeSet<String>, now: Now) -> bool {
        let known = |serial: Option<&String>| {
            self.devices.iter().any(|k| k.is(caller) && k.fresh(now.wall) && k.serial.as_ref() == serial)
        };
        match caller.way {
            Way::Cable => !serials.is_empty() && serials.iter().all(|s| known(Some(s))),
            Way::Wifi | Way::Tailscale => known(None),
        }
    }

    fn forget(&mut self, device_id: &str, addr: Option<IpAddr>) -> usize {
        let had = self.devices.len();
        self.devices.retain(|k| !is_of(device_id, addr, &k.device_id, k.addr));
        had - self.devices.len()
    }
}

/// A connection in [`Door::connected`]; out of it when dropped, however it ends.
#[must_use]
pub struct Connection {
    door: Door,
    id: u64,
    /// Set when it has to end, and told on `notify`: those of its session too.
    pub stop: Arc<AtomicBool>,
    pub notify: Arc<Notify>,
}

impl Connection {
    /// Returns when it has to end.
    pub async fn ended(&self) {
        loop {
            // Made before the look: a word in between is not missed.
            let told = self.notify.notified();
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            told.await;
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.door.state().live.remove(&self.id);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    In,
    /// A question to put on the screen.
    Ask,
    /// The question about this very device is there.
    Wait,
    Out(Why),
}

struct Inner {
    path: Option<PathBuf>,
    ask: Asker,
    state: Mutex<State>,
    /// One writer at a time, each with the list as it is by then.
    disk: tokio::sync::Mutex<()>,
    /// What `adb` said and when; one call at a time.
    cables: tokio::sync::Mutex<Option<(tokio::time::Instant, Option<BTreeSet<String>>)>>,
}

#[derive(Clone)]
pub struct Door(Arc<Inner>);

impl Door {
    /// `known` is the list's file, read now and only now.
    pub fn new(known: Option<PathBuf>, ask: Asker) -> Self {
        let list = known.as_deref().map(read_known).unwrap_or_default();
        let state = State { list, ..State::default() };
        Self(Arc::new(Inner {
            path: known,
            ask,
            state: Mutex::new(state),
            disk: Default::default(),
            cables: Default::default(),
        }))
    }

    /// Nothing asks yet: who is not known is refused with [`Why::CannotAsk`].
    pub fn that_cannot_ask() -> Self {
        Self::new(known_path(), Arc::new(|_| Box::pin(async { Answer::CannotAsk })))
    }

    /// The devices let in and not yet out of date.
    pub fn known(&self) -> Vec<Known> {
        let wall = Now::read().wall;
        self.state().list.devices.iter().filter(|k| k.fresh(wall)).cloned().collect()
    }

    /// A connection of `caller`, before anything is decided about it: forgetting the device ends
    /// it from here on, wherever it is.
    pub fn connected(&self, caller: &Caller) -> Connection {
        let (stop, notify) = (Arc::new(AtomicBool::new(false)), Arc::new(Notify::new()));
        let mut st = self.state();
        let id = st.next;
        st.next += 1;
        st.live.insert(id, Live { caller: caller.clone(), stop: stop.clone(), notify: notify.clone() });
        Connection { door: self.clone(), id, stop, notify }
    }

    /// Forgets a device at `addr`, or at every address: it is not known and not allowed any more,
    /// and its connections end. An error when that is not done: what was
    /// decided holds for the next connections all the same.
    pub async fn forget(&self, device_id: &str, addr: Option<IpAddr>) -> Result<usize, &'static str> {
        let (gone, ending) = {
            let mut st = self.state();
            let gone = st.list.forget(device_id, addr);
            st.permits.retain(|p| !is_of(device_id, addr, &p.caller.device_id, p.caller.addr));
            // An «Allow» on its way is of before.
            st.asking.take_if(|c| is_of(device_id, addr, &c.device_id, c.addr));
            let ending: Vec<u64> = st
                .live
                .iter()
                .filter(|(_, l)| is_of(device_id, addr, &l.caller.device_id, l.caller.addr))
                .map(|(id, _)| *id)
                .collect();
            (gone, ending)
        };
        info!(gone, connections = ending.len(), "a Sidecar device is forgotten");
        let ended = async {
            loop {
                {
                    let st = self.state();
                    let mut left = ending.iter().filter_map(|id| st.live.get(id)).peekable();
                    if left.peek().is_none() {
                        return;
                    }
                    for l in left {
                        l.stop.store(true, Ordering::Relaxed);
                        l.notify.notify_waiters();
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let (ended, written) = tokio::join!(tokio::time::timeout(END_LIMIT, ended), self.save());
        ended.map_err(|_| "its session did not end")?;
        written.map_err(|_| "the list could not be written")?;
        Ok(gone)
    }

    /// Asks about new devices again for two minutes, whatever was answered before, once. It lets
    /// nobody in: the question still has to be answered.
    pub fn allow_new(&self) {
        self.state().allow_new = boot_ms() + ALLOW_NEW;
    }

    async fn save(&self) -> std::io::Result<()> {
        let Some(path) = self.0.path.clone() else { return Ok(()) };
        let _one = self.0.disk.lock().await;
        let list = self.state().list.clone();
        let written = tokio::task::spawn_blocking(move || write_known(&path, &list))
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e)));
        if let Err(e) = &written {
            warn!(error = %e, "the known Sidecar devices could not be written");
        }
        written
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Asks `adb` which phones and tablets are on a cable; `None` when it did not say. `anew`
    /// does not take what it said a moment ago.
    pub async fn cables(&self, anew: bool) -> Option<BTreeSet<String>> {
        self.cables_by(anew, crate::usb::adb_serials()).await
    }

    async fn cables_by(
        &self,
        anew: bool,
        adb: impl Future<Output = Option<Vec<String>>>,
    ) -> Option<BTreeSet<String>> {
        let mut last = self.0.cables.lock().await;
        if let Some((at, said)) = &*last
            && !anew
            && at.elapsed() < CABLES_HOLD
        {
            return said.clone();
        }
        let said: Option<BTreeSet<String>> = adb.await.map(|s| s.into_iter().collect());
        *last = Some((tokio::time::Instant::now(), said.clone()));
        said
    }

    /// Lets `caller` in, or says why not. `waits_s` is what its hello says.
    pub async fn enter(&self, caller: Caller, name: &str, waits_s: Option<i64>) -> Result<(), Why> {
        // The app's time runs while `adb` is asked, too.
        let until = tokio::time::Instant::now() + WAIT;
        let serials = match caller.way {
            Way::Cable => self.cables(false).await.unwrap_or_default(),
            Way::Wifi | Way::Tailscale => BTreeSet::new(),
        };
        match self.step(&caller, name, &serials, Now::read()) {
            Step::In => return Ok(self.let_in()),
            Step::Out(why) => return Err(why),
            Step::Ask => self.ask(&caller, name, &serials),
            Step::Wait => {}
        }
        let Some(mut on) = self.state().asked.clone() else { return Err(Why::Waiting) };
        let answered = tokio::time::timeout_at(until, on.answer.wait_for(Option::is_some)).await;
        let answer = match answered {
            Ok(Ok(a)) => (*a).unwrap_or(Answer::CannotAsk),
            Ok(Err(_)) => Answer::CannotAsk,
            Err(_) if on.since.elapsed() + LAST_WORD < app_tries(waits_s) => return Err(Why::Waiting),
            Err(_) => return Err(Why::Allow),
        };
        match answer {
            Answer::Allow => {
                let into = self.state().lets_in(&caller, name, &serials, Now::read());
                // Not when forgotten meanwhile, or on another cable.
                if into { Ok(self.let_in()) } else { Err(Why::Allow) }
            }
            Answer::Busy => Err(Why::Allow),
            Answer::Locked => Err(Why::Unlock),
            Answer::CannotAsk => Err(Why::CannotAsk),
            Answer::Deny | Answer::Timeout => Err(Why::No),
        }
    }

    fn let_in(&self) {
        let door = self.clone();
        tokio::spawn(async move { door.save().await });
    }

    /// Asks the user, whatever becomes of the connection.
    fn ask(&self, caller: &Caller, name: &str, serials: &BTreeSet<String>) {
        info!(addr = %caller.addr, way = ?caller.way, "asking the user about a new Sidecar device");
        let (tx, rx) = watch::channel(None);
        let since = tokio::time::Instant::now();
        self.state().asked = Some(OnScreen { caller: caller.clone(), since, answer: rx });
        let mut asked = Asked {
            door: self.clone(),
            of: Some((caller.clone(), serials.clone())),
            answer: Answer::CannotAsk,
            tell: tx,
        };
        let question = Question { name: clean(name), addr: caller.addr, way: caller.way };
        tokio::spawn(async move {
            let ask = (asked.door.0.ask)(question);
            asked.answer = tokio::time::timeout(ANSWER_LIMIT, ask).await.unwrap_or(Answer::Timeout);
            drop(asked);
        });
    }

    fn step(&self, caller: &Caller, name: &str, serials: &BTreeSet<String>, now: Now) -> Step {
        if !nameable(&caller.device_id) {
            return Step::Out(Why::No);
        }
        let mut st = self.state();
        if st.lets_in(caller, name, serials, now) {
            return Step::In;
        }
        if st.asking.is_some() || st.asked.is_some() {
            // Another device's: its turn has not come.
            let mine = st.asked.as_ref().is_some_and(|a| a.caller == *caller);
            return if mine { Step::Wait } else { Step::Out(Why::Allow) };
        }
        if now.boot < st.wait_until && now.boot >= st.allow_new {
            return Step::Out(Why::No);
        }
        // The two minutes were for one question, not for as many as somebody sends.
        st.allow_new = 0;
        st.asking = Some(caller.clone());
        Step::Ask
    }

    fn answered(&self, caller: Caller, serials: BTreeSet<String>, answer: Answer, now: Now) {
        info!(?answer, way = ?caller.way, "the user was asked about a Sidecar device");
        let mut st = self.state();
        st.asked = None;
        let still = st.asking.take().is_some();
        match answer {
            Answer::Allow if !still => {}
            Answer::Allow => {
                st.noes = 0;
                st.wait_until = 0;
                st.permits.retain(|p| p.until > now.boot && p.caller != caller);
                st.permits.push(Permit { caller, serials, until: now.boot + PERMIT });
            }
            Answer::Deny | Answer::Timeout => {
                if now.boot.saturating_sub(st.wait_until) > FORGIVEN {
                    st.noes = 0;
                }
                st.wait_until = now.boot + WAITS[st.noes.min(WAITS.len() - 1)];
                st.noes += 1;
            }
            Answer::Locked | Answer::Busy | Answer::CannotAsk => {}
        }
    }

    /// Whether to tell the desktop too that it cannot ask: not at every try.
    pub fn tells_the_desktop(&self) -> bool {
        let now = boot_ms();
        let mut st = self.state();
        let due = st.told.is_none_or(|t| now.saturating_sub(t) > 10 * MINUTE);
        if due {
            st.told = Some(now);
        }
        due
    }
}

/// A question on its way; however it ends the next one may be asked.
struct Asked {
    door: Door,
    of: Option<(Caller, BTreeSet<String>)>,
    answer: Answer,
    tell: watch::Sender<Option<Answer>>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        if let Some((caller, serials)) = self.of.take() {
            self.door.answered(caller, serials, self.answer, Now::read());
            // After it counts: who waits comes in with it.
            self.tell.send_replace(Some(self.answer));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const T: Now = Now { boot: 1_000_000_000, wall: 2_000_000_000 };

    fn at(minutes: u64) -> Now {
        Now { boot: T.boot + minutes * MINUTE, wall: T.wall + minutes * 60 }
    }

    struct Bench {
        dir: PathBuf,
        door: Door,
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn bench(tag: &str, ask: Asker) -> Bench {
        let dir = std::env::temp_dir().join(format!("lume-f92-door-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let door = Door::new(Some(dir.join("lume-connect/sidecar-known.json")), ask);
        Bench { dir, door }
    }

    fn silent(tag: &str) -> Bench {
        bench(tag, Arc::new(|_| Box::pin(std::future::pending())))
    }

    fn who(id: &str, addr: &str, way: Way) -> Caller {
        Caller { device_id: id.into(), addr: addr.parse().unwrap(), way }
    }

    fn cables(s: &[&str]) -> BTreeSet<String> {
        s.iter().map(|s| s.to_string()).collect()
    }

    impl Bench {
        fn step(&self, c: &Caller, s: &[&str], now: Now) -> Step {
            self.door.step(c, "Tab", &cables(s), now)
        }

        fn answer(&self, c: &Caller, s: &[&str], a: Answer, now: Now) {
            self.door.answered(c.clone(), cables(s), a, now);
        }

        fn list(&self) -> PathBuf {
            self.dir.join("lume-connect/sidecar-known.json")
        }

        /// The same desktop, its service started again.
        fn again(&self) -> Door {
            Door::new(Some(self.list()), self.door.0.ask.clone())
        }
    }

    #[test]
    fn a_device_is_asked_about_once_for_each_address_and_way() {
        let b = silent("once");
        let tab = who("tab", "192.168.0.20", Way::Wifi);
        assert_eq!(b.step(&tab, &[], at(0)), Step::Ask);
        assert_eq!(b.step(&tab, &[], at(0)), Step::Out(Why::Allow), "one question at a time");
        b.answer(&tab, &[], Answer::Allow, at(0));
        assert_eq!(b.step(&tab, &[], at(1)), Step::In);
        assert_eq!(b.step(&tab, &[], at(60)), Step::In);
        for other in [
            who("tab", "192.168.0.21", Way::Wifi),
            who("tab", "192.168.0.20", Way::Tailscale),
            who("s22", "192.168.0.20", Way::Wifi),
        ] {
            assert_eq!(b.step(&other, &[], at(60)), Step::Ask, "{other:?}");
            b.answer(&other, &[], Answer::Busy, at(60));
        }
    }

    #[test]
    fn thirty_days_without_use_and_it_is_asked_about_again() {
        let b = silent("days");
        let tab = who("tab", "100.64.0.7", Way::Tailscale);
        b.step(&tab, &[], at(0));
        b.answer(&tab, &[], Answer::Allow, at(0));
        assert_eq!(b.step(&tab, &[], at(0)), Step::In);
        let day = 24 * 60;
        assert_eq!(b.step(&tab, &[], at(29 * day)), Step::In);
        assert_eq!(b.step(&tab, &[], at(58 * day)), Step::In, "each use counts again");
        assert_eq!(b.step(&tab, &[], at(89 * day)), Step::Ask);
    }

    #[test]
    fn an_allow_nobody_came_back_for_lapses() {
        let b = silent("lapse");
        let tab = who("tab", "192.168.0.20", Way::Wifi);
        b.step(&tab, &[], at(0));
        b.answer(&tab, &[], Answer::Allow, at(0));
        assert_eq!(b.step(&tab, &[], at(3)), Step::Ask);
    }

    /// The same phone, plugged in again: no other question.
    #[tokio::test]
    async fn a_phone_on_the_cable_is_asked_about_once() {
        let b = silent("cable");
        let tab = who("tab", "127.0.0.1", Way::Cable);
        assert_eq!(b.step(&tab, &["A"], at(0)), Step::Ask);
        b.answer(&tab, &["A"], Answer::Allow, at(0));
        assert_eq!(b.step(&tab, &["A"], at(1)), Step::In);
        b.door.save().await.unwrap();
        assert_eq!(b.again().step(&tab, "Tab", &cables(&["A"]), at(9000)), Step::In);
        assert_eq!(b.again().step(&tab, "Tab", &cables(&["B"]), at(1)), Step::Ask, "another phone");
        assert_eq!(b.step(&who("other", "127.0.0.1", Way::Cable), &["A"], at(1)), Step::Ask);
    }

    /// Which device of two dialled is not told by the loopback.
    #[test]
    fn a_second_phone_on_a_cable_is_not_let_in_by_the_first() {
        let b = silent("two");
        let tab = who("tab", "127.0.0.1", Way::Cable);
        b.step(&tab, &["A"], at(0));
        b.answer(&tab, &["A"], Answer::Allow, at(0));
        assert_eq!(b.step(&tab, &["A", "B"], at(1)), Step::Ask, "the permit was for A alone");
        b.answer(&tab, &["A", "B"], Answer::Allow, at(1));
        assert_eq!(b.step(&tab, &["A", "B"], at(1)), Step::In);
        assert_eq!(b.step(&tab, &["A"], at(1)), Step::In);
        assert_eq!(b.step(&tab, &["C"], at(1)), Step::Ask);
        b.answer(&tab, &["C"], Answer::Busy, at(1));
        assert_eq!(b.step(&tab, &[], at(1)), Step::Ask, "no cable at all: some program here");
    }

    #[test]
    fn a_no_is_waited_out_longer_each_time_by_everybody() {
        let b = silent("waits");
        let tab = who("tab", "192.168.0.20", Way::Wifi);
        let mut t = 0;
        for wait in [1, 5, 30, 120, 120] {
            assert_eq!(b.step(&tab, &[], at(t)), Step::Ask, "after {t} min");
            b.answer(&tab, &[], if wait == 5 { Answer::Timeout } else { Answer::Deny }, at(t));
            assert_eq!(b.step(&who("new", "192.168.0.9", Way::Wifi), &[], at(t + wait - 1)), Step::Out(Why::No));
            t += wait;
        }
        // An allow starts over.
        b.step(&tab, &[], at(t));
        b.answer(&tab, &[], Answer::Allow, at(t));
        let new = who("new", "192.168.0.9", Way::Wifi);
        b.step(&new, &[], at(t));
        b.answer(&new, &[], Answer::Deny, at(t));
        assert_eq!(b.step(&new, &[], at(t + 1)), Step::Ask);
    }

    #[test]
    fn who_is_known_comes_in_during_the_wait_and_during_a_question() {
        let b = silent("known");
        let tab = who("tab", "192.168.0.20", Way::Wifi);
        b.step(&tab, &[], at(0));
        b.answer(&tab, &[], Answer::Allow, at(0));
        b.step(&tab, &[], at(0));
        let new = who("new", "192.168.0.9", Way::Wifi);
        assert_eq!(b.step(&new, &[], at(1)), Step::Ask);
        assert_eq!(b.step(&tab, &[], at(1)), Step::In);
        b.answer(&new, &[], Answer::Deny, at(1));
        assert_eq!(b.step(&tab, &[], at(1)), Step::In);
    }

    #[test]
    fn the_settings_open_the_question_again_for_one_question() {
        for answer in [Answer::Deny, Answer::Allow] {
            let b = silent("again");
            let (tab, new) = (who("tab", "192.168.0.20", Way::Wifi), who("new", "192.168.0.9", Way::Wifi));
            b.step(&tab, &[], at(0));
            b.answer(&tab, &[], Answer::Deny, at(0));
            b.door.state().allow_new = at(2).boot;
            assert_eq!(b.step(&tab, &[], at(0)), Step::Ask);
            b.answer(&tab, &[], answer, at(0));
            // An allow starts over; the no right after it is waited out.
            if answer == Answer::Allow {
                assert_eq!(b.step(&new, &[], at(0)), Step::Ask);
                b.answer(&new, &[], Answer::Deny, at(0));
            }
            assert_eq!(b.step(&new, &[], at(0)), Step::Out(Why::No), "after {answer:?}");
            b.door.state().allow_new = at(0).boot;
            assert_eq!(b.step(&new, &[], at(0)), Step::Out(Why::No), "the two minutes went by");
        }
    }

    /// The folder is made too: nothing of the Sidecar may have written there yet.
    #[tokio::test]
    async fn the_list_is_private_holds_no_secret_and_broken_knows_nobody() {
        let b = silent("file");
        let tab = who("tab", "192.168.0.20", Way::Wifi);
        b.step(&tab, &[], at(0));
        b.answer(&tab, &[], Answer::Allow, at(0));
        b.step(&tab, &[], at(0));
        b.door.save().await.unwrap();
        let path = b.list();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let mut keys: Vec<_> = v["devices"][0].as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["addr", "device_id", "last_seen", "name", "way"]);
        assert_eq!(b.again().step(&tab, "Tab", &cables(&[]), at(0)), Step::In);

        assert_eq!(forget_in(&path, "tab", Some("10.0.0.1".parse().unwrap())).unwrap(), 0);
        assert_eq!(forget_in(&path, "tab", None).unwrap(), 1);
        assert_eq!(b.again().step(&tab, "Tab", &cables(&[]), at(0)), Step::Ask);
        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(b.again().step(&tab, "Tab", &cables(&[]), at(0)), Step::Ask);
    }

    /// What somebody left at the temporary name is never written through.
    #[tokio::test]
    async fn the_list_does_not_follow_a_link() {
        let b = silent("link");
        b.door.save().await.unwrap();
        let other = b.dir.join("other");
        std::fs::write(&other, "mine").unwrap();
        std::os::unix::fs::symlink(&other, b.list().with_extension("json.tmp")).unwrap();
        b.door.save().await.unwrap();
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "mine");
    }

    #[tokio::test]
    async fn forgetting_ends_what_the_device_has_here() {
        let b = silent("forget");
        let (tab, s22) = (who("tab", "192.168.0.20", Way::Wifi), who("s22", "192.168.0.21", Way::Wifi));
        let cable = who("tab", "127.0.0.1", Way::Cable);
        for c in [&tab, &s22] {
            b.step(c, &[], at(0));
            b.answer(c, &[], Answer::Allow, at(0));
            assert_eq!(b.step(c, &[], at(0)), Step::In);
        }
        b.step(&cable, &["A"], at(0));
        b.answer(&cable, &["A"], Answer::Allow, at(0));
        assert_eq!(b.step(&cable, &["A"], at(0)), Step::In);
        // Allowed, not back yet.
        let moved = who("tab", "192.168.0.30", Way::Wifi);
        b.step(&moved, &[], at(0));
        b.answer(&moved, &[], Answer::Allow, at(0));
        let (on, other) = (b.door.connected(&tab), b.door.connected(&s22));
        let session = tokio::spawn(async move { on.ended().await });

        assert_eq!(b.door.forget("tab", None).await, Ok(2));
        session.await.unwrap();
        assert!(!other.stop.load(Ordering::Relaxed), "another device's goes on");
        assert_eq!(b.step(&s22, &[], at(0)), Step::In);
        for (c, s) in [(&tab, &[][..]), (&cable, &["A"][..]), (&moved, &[][..])] {
            assert_eq!(b.step(c, s, at(0)), Step::Ask, "{c:?}");
            b.answer(c, s, Answer::Busy, at(0));
        }
        assert_eq!(b.again().step(&tab, "Tab", &cables(&[]), at(0)), Step::Ask, "on the disk too");
    }

    /// And the next question can be asked: nothing is left waiting for it.
    #[tokio::test(start_paused = true)]
    async fn forgotten_while_the_user_is_asked_an_allow_is_of_nobody() {
        let b = bench("void", answers_after(3, Answer::Allow));
        let tab = who("tab", "192.168.0.20", Way::Wifi);
        let (door, caller) = (b.door.clone(), tab.clone());
        let waits = tokio::spawn(async move { door.enter(caller, "Tab", None).await });
        tokio::time::sleep(Duration::from_secs(1)).await;
        b.door.forget("tab", None).await.unwrap();
        assert_eq!(waits.await.unwrap(), Err(Why::Allow));
        assert_eq!(b.door.known(), []);
        assert_eq!(b.door.enter(tab, "Tab", None).await, Ok(()), "asked about again, and allowed");
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_that_does_not_end_is_told() {
        let b = bench("stuck", Arc::new(|_| Box::pin(std::future::pending())));
        let tab = who("tab", "192.168.0.20", Way::Wifi);
        let _stuck = b.door.connected(&tab);
        assert_eq!(b.door.forget("tab", None).await, Err("its session did not end"));
    }

    /// Sixteen phones at once, one `adb`; and one that hangs holds each of them once, not in line.
    #[tokio::test(start_paused = true)]
    async fn adb_is_asked_once_for_many_connections() {
        use std::sync::atomic::AtomicUsize;
        let b = silent("adb");
        let calls = Arc::new(AtomicUsize::new(0));
        for said in [Some(vec!["A".to_string()]), None] {
            calls.store(0, Ordering::Relaxed);
            tokio::time::sleep(CABLES_HOLD).await;
            let started = tokio::time::Instant::now();
            let all: Vec<_> = (0..16)
                .map(|_| {
                    let (door, calls, said) = (b.door.clone(), calls.clone(), said.clone());
                    tokio::spawn(async move {
                        let adb = async {
                            calls.fetch_add(1, Ordering::Relaxed);
                            tokio::time::sleep(Duration::from_secs(2)).await;
                            said
                        };
                        door.cables_by(false, adb).await
                    })
                })
                .collect();
            for one in all {
                assert_eq!(one.await.unwrap(), said.clone().map(|s| s.into_iter().collect()));
            }
            assert_eq!(calls.load(Ordering::Relaxed), 1);
            assert_eq!(started.elapsed(), Duration::from_secs(2));
        }
    }

    #[test]
    fn a_device_without_an_id_is_never_asked_about() {
        let b = silent("id");
        let long = "x".repeat(MAX_ID + 1);
        for id in ["", "  ", long.as_str()] {
            assert_eq!(b.step(&who(id, "192.168.0.20", Way::Wifi), &[], at(0)), Step::Out(Why::No));
        }
    }

    #[test]
    fn the_name_cannot_dress_up_the_question() {
        assert_eq!(clean("Tab\nS7\u{202e}\u{200b}  Ultra\t"), "Tab S7 Ultra");
        assert_eq!(clean(&"é".repeat(90)).chars().count(), MAX_NAME);
    }

    #[tokio::test(start_paused = true)]
    async fn the_refusal_says_what_to_do_next() {
        for (answer, why) in [
            (Answer::Locked, Why::Unlock),
            (Answer::CannotAsk, Why::CannotAsk),
            (Answer::Busy, Why::Allow),
            (Answer::Deny, Why::No),
        ] {
            let b = bench("next", Arc::new(move |_| Box::pin(async move { answer })));
            let tab = who("tab", "192.168.0.20", Way::Wifi);
            assert_eq!(b.door.enter(tab, "Tab", None).await, Err(why), "{answer:?}");
        }
        assert_eq!(Why::Allow.text_in(true), "Permita este aparelho no computador e abra o Sidecar de novo.");
    }

    fn answers_after(secs: u64, answer: Answer) -> Asker {
        Arc::new(move |_| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_secs(secs)).await;
                answer
            })
        })
    }

    /// The one connection the device made, with the card up for three seconds.
    #[tokio::test(start_paused = true)]
    async fn an_allow_lets_in_the_connection_that_waits() {
        let b = bench("same", answers_after(3, Answer::Allow));
        let tab = who("tab", "192.168.0.20", Way::Wifi);
        assert_eq!(b.door.enter(tab, "Tab", None).await, Ok(()));
    }

    /// A slow `adb` does not make it wait past the app's 6 s.
    #[tokio::test(start_paused = true)]
    async fn the_time_adb_takes_is_of_the_same_wait() {
        let b = silent("slow-adb");
        let door = b.door.clone();
        let adb = async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            Some(vec!["A".to_string()])
        };
        let slow = tokio::spawn(async move { door.cables_by(false, adb).await });
        tokio::task::yield_now().await;
        let started = tokio::time::Instant::now();
        let tab = who("tab", "127.0.0.1", Way::Cable);
        assert_eq!(b.door.enter(tab, "Tab", None).await, Err(Why::Waiting));
        assert_eq!(started.elapsed().as_secs(), WAIT.as_secs());
        slow.await.unwrap();
    }

    /// As the app does: it dials again by itself while the user makes up his mind, and nobody
    /// touches the tablet.
    #[tokio::test(start_paused = true)]
    async fn the_app_dialling_again_finds_the_same_question() {
        let (old, new) = (None, Some(60));
        for (waits, secs, end) in [
            (old, 10, Ok(())),
            (old, 15, Ok(())),
            (old, 40, Err(Why::Allow)),
            (new, 40, Ok(())),
            (new, 57, Ok(())),
            (new, 64, Err(Why::Allow)),
        ] {
            let b = bench("again-by-itself", answers_after(secs, Answer::Allow));
            let tab = who("tab", "192.168.0.20", Way::Wifi);
            let started = tokio::time::Instant::now();
            let mut last = Err(Why::Waiting);
            for pause in [250, 500, 1_000].into_iter().chain(std::iter::repeat(2_000)) {
                last = b.door.enter(tab.clone(), "Tab", waits).await;
                if last != Err(Why::Waiting) || started.elapsed() >= app_tries(waits) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(pause)).await;
            }
            assert_eq!(last, end, "{waits:?}, answered after {secs} s");
            // Another device does not take that question for its own.
            if (waits, secs) == (old, 40) {
                let other = who("other", "192.168.0.21", Way::Wifi);
                assert_eq!(b.door.enter(other, "O", None).await, Err(Why::Allow));
            }
        }
    }

    #[test]
    fn how_long_the_app_waits_is_believed_up_to_a_minute() {
        for (said, secs) in [(None, 15), (Some(0), 15), (Some(-5), 15), (Some(60), 60), (Some(i64::MAX), 60)] {
            assert_eq!(app_tries(said).as_secs(), secs, "{said:?}");
        }
    }

    #[tokio::test]
    async fn an_asker_that_dies_does_not_block_the_next_question() {
        let b = bench("dies", Arc::new(|_| Box::pin(async { panic!("gone") })));
        for _ in 0..2 {
            let tab = who("tab", "192.168.0.20", Way::Wifi);
            assert_eq!(b.door.enter(tab, "Tab", None).await, Err(Why::CannotAsk));
        }
    }
}
