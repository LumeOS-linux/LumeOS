//! Who may come in. Knowing the pairing token is not enough (the relay has it too): until the
//! pair has a key of its own, the desktop asks its user once for each device, address and way.
//!
//! The order is: the token is proved, then this, and only then does a connection change anything
//! (the choice of cable or Wi-Fi, the session that is on, the screen). A refused one changed
//! nothing.
//!
//! - A device let in over the home network or Tailscale is remembered for [`UNUSED_DAYS`] days
//!   without use, in `sidecar-known.json` (0600, no secret in it). A file missing or broken:
//!   nobody is known.
//! - Over the cable it holds while the cable is in, and is never written: the cable does not
//!   prove which program of the phone dialled.
//! - The connection does not wait for the user: it is refused with what to do, and the next one,
//!   within [`PERMIT`], comes in.
//! - One question at a time. After a no, or no answer, nobody is asked about for a while
//!   ([`WAITS`]); the Settings open that again for two minutes ([`allow_new`]).

use std::collections::BTreeSet;
use std::io::Write;
use std::net::IpAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::nets::Way;

const MINUTE: u64 = 60_000;
pub const UNUSED_DAYS: u64 = 30;
/// How long an «Allow» waits for the device to come back.
const PERMIT: u64 = 2 * MINUTE;
/// A cable out for less than this was never out.
const CABLE_BACK: u64 = 2 * MINUTE;
/// How long nobody is asked about after the first, second, third and later no in a row.
const WAITS: [u64; 4] = [MINUTE, 5 * MINUTE, 30 * MINUTE, 120 * MINUTE];
/// A no this long ago does not count for the next wait.
const FORGIVEN: u64 = 24 * 60 * MINUTE;
const ALLOW_NEW: u64 = 2 * MINUTE;
/// The question may take a minute; past this whoever asks is stuck.
const ANSWER_LIMIT: Duration = Duration::from_secs(65);
/// What needs nobody (the screen is locked, nothing can ask) is answered by then.
const AT_ONCE: Duration = Duration::from_millis(800);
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
}

impl Why {
    /// What the device shows, in the language of this desktop.
    pub fn text(self) -> &'static str {
        self.text_in(portuguese())
    }

    fn text_in(self, pt: bool) -> &'static str {
        match (self, pt) {
            (Self::Allow, false) => "Allow this device on the computer, then open Sidecar again.",
            (Self::Allow, true) => "Permita este aparelho no computador e abra o Sidecar de novo.",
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

/// A device let in over the home network or Tailscale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    pub device_id: String,
    pub name: String,
    pub addr: IpAddr,
    pub way: Way,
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

#[derive(Default, Serialize, Deserialize)]
struct KnownFile {
    v: u32,
    devices: Vec<Known>,
}

/// `sidecar-known.json`, next to `sidecar.json`.
pub fn known_path() -> Option<PathBuf> {
    Some(crate::lumecomp::sidecar_config_path()?.with_file_name("sidecar-known.json"))
}

/// The devices let in and not yet out of date.
pub fn known_in(path: &Path) -> Vec<Known> {
    let wall = Now::read().wall;
    read_known(path).into_iter().filter(|k| k.fresh(wall)).collect()
}

fn read_known(path: &Path) -> Vec<Known> {
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                warn!(error = %e, "the known Sidecar devices could not be read: nobody is known");
            }
            return Vec::new();
        }
    };
    match serde_json::from_slice::<KnownFile>(&raw) {
        Ok(f) => f.devices.into_iter().filter(|k| k.way != Way::Cable).collect(),
        Err(_) => {
            warn!("the list of known Sidecar devices is broken: nobody is known");
            Vec::new()
        }
    }
}

/// Changes the list whole, one writer at a time (the service, and `forget` from the Settings).
fn edit_known(path: &Path, edit: impl FnOnce(&mut Vec<Known>)) -> std::io::Result<()> {
    let private = |p: &Path| {
        std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(p)
    };
    let lock = private(&path.with_extension("lock"))?;
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)?;
    let mut devices = read_known(path);
    edit(&mut devices);
    let raw = serde_json::to_vec_pretty(&KnownFile { v: 1, devices }).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    // Left by one that died halfway, maybe with other permissions.
    let _ = std::fs::remove_file(&tmp);
    let mut out = private(&tmp)?;
    out.write_all(&raw)?;
    out.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Forgets a device at `addr`, or at every address: the next time it is asked about. The session
/// it may have goes on.
pub fn forget(path: &Path, device_id: &str, addr: Option<IpAddr>) -> std::io::Result<usize> {
    if !path.exists() {
        return Ok(0);
    }
    let mut gone = 0;
    edit_known(path, |all| {
        let before = all.len();
        all.retain(|k| k.device_id != device_id || addr.is_some_and(|a| a != k.addr));
        gone = before - all.len();
    })?;
    Ok(gone)
}

/// `$XDG_RUNTIME_DIR/lume-sidecar/allow-new`: until when, since the boot, a no is not waited out.
pub fn allow_new_path() -> Option<PathBuf> {
    Some(crate::presence::sessions_path()?.with_file_name("allow-new"))
}

/// Asks about new devices again for two minutes, whatever was answered before. It lets nobody
/// in: the question still has to be answered.
pub fn allow_new(path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, (boot_ms() + ALLOW_NEW).to_string())
}

struct Permit {
    caller: Caller,
    serials: BTreeSet<String>,
    until: u64,
}

/// A device let in through the cable of `serial`.
struct Cabled {
    device_id: String,
    serial: String,
    /// Since when the cable is out.
    out: Option<u64>,
}

#[derive(Default)]
struct State {
    asking: bool,
    permits: Vec<Permit>,
    cabled: Vec<Cabled>,
    /// Noes in a row, and until when nobody is asked about.
    noes: usize,
    wait_until: u64,
    told: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    In,
    Ask,
    Out(Why),
}

struct Inner {
    known: Option<PathBuf>,
    allow_new: Option<PathBuf>,
    ask: Asker,
    state: Mutex<State>,
}

#[derive(Clone)]
pub struct Door(Arc<Inner>);

impl Door {
    pub fn new(known: Option<PathBuf>, allow_new: Option<PathBuf>, ask: Asker) -> Self {
        Self(Arc::new(Inner { known, allow_new, ask, state: Mutex::default() }))
    }

    /// Nothing asks yet: who is not known is refused with [`Why::CannotAsk`].
    pub fn that_cannot_ask() -> Self {
        Self::new(known_path(), allow_new_path(), Arc::new(|_| Box::pin(async { Answer::CannotAsk })))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The phones and tablets on a cable now, by serial number.
    pub fn cables(&self, serials: &BTreeSet<String>) {
        self.cables_at(serials, Now::read());
    }

    fn cables_at(&self, serials: &BTreeSet<String>, now: Now) {
        self.state().cabled.retain_mut(|c| {
            let back = c.out.is_none_or(|out| now.boot.saturating_sub(out) <= CABLE_BACK);
            if serials.contains(&c.serial) {
                c.out = None;
            } else {
                c.out.get_or_insert(now.boot);
            }
            back
        });
    }

    /// Lets `caller` in, or says why not. `serials` are the devices on a cable now.
    pub async fn enter(&self, caller: Caller, name: &str, serials: BTreeSet<String>) -> Result<(), Why> {
        match self.step(&caller, name, &serials, Now::read()) {
            Step::In => return Ok(()),
            Step::Out(why) => return Err(why),
            Step::Ask => {}
        }
        info!(addr = %caller.addr, way = ?caller.way, "asking the user about a new Sidecar device");
        let question = Question { name: clean(name), addr: caller.addr, way: caller.way };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let door = self.clone();
        tokio::spawn(async move {
            let mut asked = Asked { door, of: Some((caller, serials)), answer: Answer::CannotAsk };
            let ask = (asked.door.0.ask)(question);
            asked.answer = tokio::time::timeout(ANSWER_LIMIT, ask).await.unwrap_or(Answer::Timeout);
            let answer = asked.answer;
            drop(asked);
            let _ = tx.send(answer);
        });
        Err(match tokio::time::timeout(AT_ONCE, rx).await {
            Ok(Ok(Answer::Locked)) => Why::Unlock,
            Ok(Ok(Answer::CannotAsk) | Err(_)) => Why::CannotAsk,
            Ok(Ok(Answer::Deny | Answer::Timeout)) => Why::No,
            // On the screen now, or behind another question.
            Ok(Ok(Answer::Allow | Answer::Busy)) | Err(_) => Why::Allow,
        })
    }

    fn step(&self, caller: &Caller, name: &str, serials: &BTreeSet<String>, now: Now) -> Step {
        self.cables_at(serials, now);
        // Without an id, or with one that is not one, there is nothing to know it by.
        let nameable = !caller.device_id.trim().is_empty() && caller.device_id.len() <= MAX_ID;
        if !nameable {
            return Step::Out(Why::No);
        }
        let mut st = self.state();
        let known = match caller.way {
            Way::Cable => {
                !serials.is_empty()
                    && serials.iter().all(|s| {
                        st.cabled.iter().any(|c| c.device_id == caller.device_id && c.serial == *s)
                    })
            }
            _ => self.0.known.as_deref().is_some_and(|p| {
                read_known(p).iter().any(|k| k.is(caller) && k.fresh(now.wall))
            }),
        };
        let permit = st.permits.iter().position(|p| {
            p.until > now.boot && p.caller == *caller && (caller.way != Way::Cable || p.serials == *serials)
        });
        if !known && permit.is_none() {
            if st.asking {
                return Step::Out(Why::Allow);
            }
            if now.boot < st.wait_until && !self.asks_again(now) {
                return Step::Out(Why::No);
            }
            st.asking = true;
            return Step::Ask;
        }
        if let Some(i) = permit {
            st.permits.remove(i);
        }
        if caller.way != Way::Cable {
            self.remember(caller, name, now);
        } else if !known {
            st.cabled.retain(|c| c.device_id != caller.device_id);
            st.cabled.extend(serials.iter().map(|s| Cabled {
                device_id: caller.device_id.clone(),
                serial: s.clone(),
                out: None,
            }));
        }
        Step::In
    }

    fn remember(&self, caller: &Caller, name: &str, now: Now) {
        let Some(path) = &self.0.known else { return };
        let written = edit_known(path, |all| {
            all.retain(|k| k.fresh(now.wall) && !k.is(caller));
            all.push(Known {
                device_id: caller.device_id.clone(),
                name: clean(name),
                addr: caller.addr,
                way: caller.way,
                last_seen: now.wall,
            });
            // The longest unused go first.
            all.sort_by_key(|k| std::cmp::Reverse(k.last_seen));
            all.truncate(MAX_KNOWN);
        });
        if let Err(e) = written {
            warn!(error = %e, "the Sidecar device could not be remembered: it is asked about again");
        }
    }

    fn asks_again(&self, now: Now) -> bool {
        let until = self.0.allow_new.as_deref().and_then(|p| std::fs::read_to_string(p).ok());
        // No further than it can be set: a file of another boot does not hold for hours.
        until
            .and_then(|s| s.trim().parse::<u64>().ok())
            .is_some_and(|u| u > now.boot && u <= now.boot + ALLOW_NEW)
    }

    fn answered(&self, caller: Caller, serials: BTreeSet<String>, answer: Answer, now: Now) {
        info!(?answer, way = ?caller.way, "the user was asked about a Sidecar device");
        let mut st = self.state();
        st.asking = false;
        match answer {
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
                // The two minutes were for one question, not for as many as somebody sends.
                if let Some(p) = &self.0.allow_new {
                    let _ = std::fs::remove_file(p);
                }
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
}

impl Drop for Asked {
    fn drop(&mut self) {
        if let Some((caller, serials)) = self.of.take() {
            self.door.answered(caller, serials, self.answer, Now::read());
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
        let door = Door::new(Some(dir.join("sidecar-known.json")), Some(dir.join("allow-new")), ask);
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

    #[test]
    fn the_cable_holds_while_it_is_in() {
        let b = silent("cable");
        let tab = who("tab", "127.0.0.1", Way::Cable);
        b.step(&tab, &["A"], at(0));
        b.answer(&tab, &["A"], Answer::Allow, at(0));
        assert_eq!(b.step(&tab, &["A"], at(1)), Step::In);
        assert_eq!(b.step(&tab, &["A"], at(600)), Step::In);
        // Out for a minute: never out.
        b.door.cables_at(&cables(&[]), at(601));
        assert_eq!(b.step(&tab, &["A"], at(602)), Step::In);
        // Out for longer.
        b.door.cables_at(&cables(&[]), at(603));
        assert_eq!(b.step(&tab, &["A"], at(606)), Step::Ask);
        assert!(!b.dir.join("sidecar-known.json").exists(), "never written");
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
    fn the_settings_open_the_question_again_for_one_answer() {
        let b = silent("again");
        let tab = who("tab", "192.168.0.20", Way::Wifi);
        let flag = b.dir.join("allow-new");
        b.step(&tab, &[], at(0));
        b.answer(&tab, &[], Answer::Deny, at(0));
        std::fs::write(&flag, (T.boot + ALLOW_NEW).to_string()).unwrap();
        assert_eq!(b.step(&tab, &[], at(0)), Step::Ask);
        b.answer(&tab, &[], Answer::Deny, at(0));
        assert_eq!(b.step(&tab, &[], at(0)), Step::Out(Why::No));
        // Of another boot, or past.
        std::fs::write(&flag, (T.boot + 600 * MINUTE).to_string()).unwrap();
        assert_eq!(b.step(&tab, &[], at(0)), Step::Out(Why::No));
        std::fs::write(&flag, T.boot.to_string()).unwrap();
        assert_eq!(b.step(&tab, &[], at(0)), Step::Out(Why::No));
    }

    #[test]
    fn the_list_is_private_holds_no_secret_and_broken_knows_nobody() {
        let b = silent("file");
        let tab = who("tab", "192.168.0.20", Way::Wifi);
        b.step(&tab, &[], at(0));
        b.answer(&tab, &[], Answer::Allow, at(0));
        b.step(&tab, &[], at(0));
        let path = b.dir.join("sidecar-known.json");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let mut keys: Vec<_> = v["devices"][0].as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["addr", "device_id", "last_seen", "name", "way"]);

        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(b.step(&tab, &[], at(0)), Step::Ask);
        b.answer(&tab, &[], Answer::Allow, at(0));
        assert_eq!(b.step(&tab, &[], at(0)), Step::In);
        assert_eq!(forget(&path, "tab", Some("10.0.0.1".parse().unwrap())).unwrap(), 0);
        assert_eq!(forget(&path, "tab", None).unwrap(), 1);
        assert_eq!(b.step(&tab, &[], at(0)), Step::Ask);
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
            assert_eq!(b.door.enter(tab, "Tab", BTreeSet::new()).await, Err(why), "{answer:?}");
        }
        assert_eq!(Why::Allow.text_in(true), "Permita este aparelho no computador e abra o Sidecar de novo.");
    }

    #[tokio::test]
    async fn an_asker_that_dies_does_not_block_the_next_question() {
        let b = bench("dies", Arc::new(|_| Box::pin(async { panic!("gone") })));
        for _ in 0..2 {
            let tab = who("tab", "192.168.0.20", Way::Wifi);
            assert_eq!(b.door.enter(tab, "Tab", BTreeSet::new()).await, Err(Why::CannotAsk));
        }
    }
}
