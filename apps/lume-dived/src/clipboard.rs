// SPDX-License-Identifier: GPL-3.0-or-later
//! A text pasted into one window through the clipboard of the user, who gets it back as it was.
//!
//! [`paste_once`] first reads all that is on the clipboard, in every format. What is marked as a secret, or
//! cannot be kept whole, cannot be given back either: then nothing is touched and nothing is pasted.
//!
//! Our text is for one program alone. Histories and the phone read every new copy, so each reader is looked up
//! by the pipe it reads from: another program gets nothing, and does not count as the window having read. Nor
//! does a helper of the window, which is not known from here. The text is marked as a secret too.
//!
//! Once Ctrl+V may be out, the text stays for [`hold`] or until that program read it, whatever becomes of the
//! request: a window that reads late would get what the user had there, and write it in the document. What the
//! user copies in the meantime is theirs, and nothing goes over it. The same when it is emptied: a password
//! manager may have done that, and the password must not come back.
//!
//! For work of more than one step there is [`Borrowed`]: several texts, and what the program copies because it was
//! asked to. Such a copy is made by the program, with no mark, so a history gets it, and [`Notice`] tells
//! `lume-clip-store` which one it was. The user may copy something of the same kind right then, and theirs is never
//! to be lost: a copy is covered only once it is proven to be ours, and until then it is there for all to read, the
//! phone too. What stands out is given back as the new copy it is, with no mark.
//!
//! What was there is kept in memory only, and is in no error, no log and no type that can be printed. It comes
//! back marked as well, for it is no new copy, and the program that sends copies to the phone finds it empty: not
//! every version of that one heeds the mark, and one that does tells the user of a password. It is whoever owns
//! its socket. When that one answers and does not say who it is, nothing is pasted. Three things do not come back: who owned it (it is the Dive now,
//! so it goes when the daemon ends), what was there when the daemon is killed in between, and a copy made in
//! the instant between the last look and the give back.
//!
//! A thread of its own talks to the compositor (`ext-data-control`), and stays to hand out what was given back
//! until somebody copies something else.

use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::Interest;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, watch};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self as device, ExtDataControlDeviceV1 as Device},
    ext_data_control_manager_v1::{self as manager, ExtDataControlManagerV1 as Manager},
    ext_data_control_offer_v1::{self as offer, ExtDataControlOfferV1 as Offer},
    ext_data_control_source_v1::{self as source, ExtDataControlSourceV1 as Source},
};

/// Longer than this for one format, twice this for all, or bigger, and it is not borrowed.
const PATIENCE: Duration = Duration::from_secs(2);
const MOST_BYTES: usize = 64 << 20;
/// How long the window has to read after Ctrl+V.
fn hold() -> Duration {
    Duration::from_millis(if in_a_hurry() { 600 } else { 3000 })
}

/// A test with a compositor of its own waits less. One by hand, on a real one, waits as the Dive does.
pub(crate) fn in_a_hurry() -> bool {
    cfg!(test) && std::env::var_os("DIVE_AREA_SOCKET").is_none()
}

const TEXTS: [&str; 5] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "TEXT", "STRING"];
/// What password managers put beside a secret. Its being there is what counts, for `wl-paste` and `lumed` too.
const SECRET: (&str, &str) = ("x-kde-passwordManagerHint", "secret");
/// Tells our own text apart from what somebody copies.
const OURS: &str = "application/x-lume-dive";
/// On what was given back: the mark of a secret beside it is ours.
const BACK: &str = "application/x-lume-dive-back";
/// The program that sends copies to the phone, for when it runs and its socket is not there. It reads through
/// programs it starts.
const PHONE: &str = if cfg!(test) { "dive-no-lumed" } else { "lumed" };
/// Files through the portal: only a key, which may be worth nothing once the program does not own the clipboard
/// any more. It does not come back, and without another format for the same files nothing is touched.
const PORTAL: [&str; 2] = ["application/vnd.portal.filetransfer", "application/vnd.portal.files"];
const FILES: [&str; 2] = ["text/uri-list", "x-special/gnome-copied-files"];
/// Orders of X11 that look like formats. To ask for the last one would take the data away.
const NO_FORMATS: [&str; 5] = ["TARGETS", "MULTIPLE", "TIMESTAMP", "SAVE_TARGETS", "DELETE"];

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Pasted {
    pub(crate) went: Went,
    pub(crate) back: Back,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Went {
    /// After Ctrl+V the program of the window read the text. In which field it put it is not known.
    Read,
    /// Ctrl+V is out, or may be, and the program did not read in time. Never to be tried again.
    Unsure,
    /// Ctrl+V is not out.
    Not(WhyNot),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum WhyNot {
    /// What is on the clipboard is marked as a secret.
    Secret,
    /// What is on the clipboard cannot be kept whole.
    CannotKeep(Unkept),
    /// Something answers on the socket of Lume Connect and does not say who it is, so what is given back could
    /// not be kept from the phone.
    ConnectUnsafe,
    /// The user copied something, or emptied the clipboard, before Ctrl+V.
    UserCopied,
    Stopped(String),
    Failed(String),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Unkept {
    /// More than [`MOST_BYTES`], all formats together: mostly a big picture.
    TooBig,
    /// The words name no content. That it takes too long is one of these.
    Other(String),
}

impl<T: Into<String>> From<T> for Unkept {
    fn from(why: T) -> Self {
        Self::Other(why.into())
    }
}

/// The clipboard at the end.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Back {
    Untouched,
    Restored,
    /// It has what the user copied meanwhile, or nothing when it was emptied.
    UserCopied,
    Failed,
}

/// Pastes `text` into the window of the program `to`, once at most.
///
/// `still` says whether the request and its window are as they were. It is asked before the clipboard is
/// touched and right before `press`. `press` sends Ctrl+V, and fails only when it is certain that nothing went
/// out. While it waits for something else before that, it says so with [`Held`]. This may be dropped at any
/// time: the clipboard comes back all the same.
pub(crate) async fn paste_once(text: &str, to: u32, still: impl Fn() -> Result<(), String>, press: impl AsyncFnOnce(Held) -> Result<(), String>) -> Pasted {
    if let Err(why) = crate::session::reach("clipboard") {
        return Pasted { went: Went::Not(WhyNot::Failed(why)), back: Back::Untouched };
    }
    let Some(to) = Program::of(to) else {
        return Pasted { went: Went::Not(WhyNot::Failed("the program of the window is gone".into())), back: Back::Untouched };
    };
    paste_through(of_the_session(), text, to, still, press).await
}

fn of_the_session() -> impl FnOnce() -> Result<(Connection, PathBuf), String> + Send + 'static {
    // where `lumed` puts it, in every version
    let phone = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(|| "/tmp".into(), PathBuf::from).join("lume-connect.sock");
    move || Connection::connect_to_env().map(|conn| (conn, phone)).map_err(|e| e.to_string())
}

async fn paste_through(
    connect: impl FnOnce() -> Result<(Connection, PathBuf), String> + Send + 'static,
    text: &str,
    to: Program,
    still: impl Fn() -> Result<(), String>,
    press: impl AsyncFnOnce(Held) -> Result<(), String>,
) -> Pasted {
    let untouched = |why| Pasted { went: Went::Not(why), back: Back::Untouched };
    if let Err(why) = still() {
        return untouched(WhyNot::Stopped(why));
    }
    let mut lent = match Borrowed::take_from(connect).await {
        Ok(lent) => lent,
        Err(why) => return untouched(why),
    };
    if let Err(why) = still() {
        return untouched(WhyNot::Stopped(why));
    }
    let went = lent.paste(text, to, still, press).await;
    Pasted { went, back: lent.give_back().await }
}

/// Whether it is certain that Ctrl+V is not out yet. When the request ends while it is, the clipboard comes back
/// at once. Nobody says so unless they know: when in doubt the text stays, see [`hold`].
#[derive(Clone, Default)]
pub(crate) struct Held(Arc<AtomicBool>);

impl Held {
    /// Nothing is out, and nothing goes out before [`Held::goes`].
    pub(crate) fn waits(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Call it right before the request with Ctrl+V leaves.
    pub(crate) fn goes(&self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Tells the thread that Ctrl+V did not go out, when this is dropped and that is certain.
struct Pressing {
    orders: mpsc::UnboundedSender<Order>,
    held: Held,
}

impl Drop for Pressing {
    fn drop(&mut self) {
        if self.held.0.load(Ordering::Acquire) {
            let _ = self.orders.send(Order::NotPressed);
        }
    }
}

type Formats = Vec<(String, Arc<[u8]>)>;

/// What became of the text on the clipboard.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fate {
    Waits,
    Read,
    /// The user copied something, or it was emptied.
    Replaced,
}

type Seen = Arc<watch::Sender<Fate>>;

/// What `lume-clip-store` reads before it puts a scene in the history: that a copy was asked for, and the sums of the
/// ones that are ours. Never what is in them. All of it ends by itself, so a Dive that is gone changes nothing.
///
/// Nothing on the clipboard says who copied, and the user may copy a scene right then. So a scene is ours only when
/// what is in it proves it, or when it came twice, and never more of them than were asked for. What stands out is of
/// the user: the history keeps it, and the clipboard has it at the end.
struct Notice {
    file: PathBuf,
    /// Until when the history waits to hear, in milliseconds since 1970.
    asks: Option<u128>,
    told: std::collections::VecDeque<(String, u128)>,
    /// How many were asked for and did not come, and how many of the ones asked for were not told yet.
    owed: usize,
    left: usize,
    /// The sums of what is ours.
    known: Vec<String>,
    unproven: Vec<(String, Formats)>,
    /// One of the user that is the same as ours.
    same: Option<Formats>,
}

/// How long the history has to come and look at a sum, and how many there are at once.
const TOLD: Duration = Duration::from_secs(5);
const MOST_TOLD: usize = 16;
/// How long it takes at most to prove whose a copy is. `lume-clip-store` waits no longer.
const PROOF: Duration = Duration::from_secs(2);
/// How long a program may take to answer a key that went out before the clipboard was given back.
const LATE: Duration = Duration::from_secs(3);

impl Notice {
    /// Beside the socket of the phone, in the directory of the session.
    fn beside(phone: &Path) -> Self {
        let file = phone.with_file_name("lume-dive-copies");
        Self { file, asks: None, told: std::collections::VecDeque::new(), owed: 0, left: 0, known: Vec::new(), unproven: Vec::new(), same: None }
    }

    fn at(after: Duration) -> u128 {
        (std::time::SystemTime::now() + after).duration_since(std::time::UNIX_EPOCH).map_or(0, |at| at.as_millis())
    }

    fn sum(copy: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(copy).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// A copy is asked for, and is read within this time or not at all.
    fn asks(&mut self, within: Duration) {
        self.asks = Some(Self::at(within + PROOF));
        self.owed += 1;
        self.left += 1;
        self.tell();
    }

    /// Whether the next scene may be one of ours: one is still to come, or one that came may be of the user.
    fn waits(&self) -> bool {
        self.owed > 0 || !self.unproven.is_empty()
    }

    /// Its sum.
    fn came(&mut self, copy: &[u8], formats: Formats) -> String {
        let sum = Self::sum(copy);
        self.owed = self.owed.saturating_sub(1);
        let again = self.known.contains(&sum) || self.unproven.iter().any(|(one, _)| *one == sum);
        self.unproven.push((sum.clone(), formats));
        if again {
            self.is_ours(sum.clone());
        }
        sum
    }

    /// Whether `copy` is an answer that was due when all was over already. It counts as told, or as no longer due.
    fn is_late(&mut self, copy: &[u8]) -> bool {
        let sum = Self::sum(copy);
        let late = self.left > 0 && self.known.contains(&sum);
        if late {
            self.unproven.push((sum.clone(), Vec::new()));
            self.is_ours(sum);
        }
        late
    }

    fn is_ours(&mut self, sum: String) {
        for (_, formats) in self.unproven.extract_if(.., |(one, _)| *one == sum) {
            if self.left == 0 {
                self.same = Some(formats);
                continue;
            }
            self.left -= 1;
            // Each is told apart, for one that is told counts for one copy and no more.
            let until = Self::at(TOLD).max(self.told.back().map_or(0, |(_, last)| last + 1));
            self.told.push_back((sum.clone(), until));
        }
        while self.told.len() > MOST_TOLD {
            self.told.pop_front();
        }
        if !self.known.contains(&sum) {
            self.known.push(sum);
        }
        if self.unproven.is_empty() {
            self.asks = None;
        }
        self.tell();
    }

    /// It is over. What the user copied meanwhile, when it was taken for one of ours.
    fn ends(&mut self) -> Option<Formats> {
        // One alone, asked for and with nothing to hold it against, is most likely the drawing.
        let stands_out = !self.known.is_empty() || self.unproven.len() > 1;
        let last = self.unproven.drain(..).next_back().filter(|_| stands_out);
        if self.asks.take().is_some() {
            self.tell();
        }
        last.map(|(_, formats)| formats).or(self.same.take())
    }

    /// When it cannot be written the history keeps the copy, as it always did.
    fn tell(&self) {
        use std::os::unix::fs::OpenOptionsExt;
        let sums = self.told.iter().map(|(sum, until)| format!("sha256 {sum} {until}\n"));
        let all: String = sums.chain(self.asks.map(|until| format!("asks {until}\n"))).collect();
        let new = self.file.with_extension("new");
        let open = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&new);
        if open.and_then(|mut file| file.write_all(all.as_bytes())).is_ok() {
            let _ = std::fs::rename(&new, &self.file);
        }
    }
}

/// How a copy that was asked for is known, and who waits for it.
type Asked = (fn(&str) -> bool, Option<oneshot::Sender<Option<String>>>);

enum Order {
    /// Puts this text on it for one program, and says whether it is there.
    Offer(String, Program, oneshot::Sender<bool>),
    /// Ctrl+V goes out once this is heard, so from here on the text stays.
    Pressed(oneshot::Sender<()>),
    /// It went out just now.
    Out,
    /// It did not go out after all.
    NotPressed,
    /// The next thing copied is one we asked for, when this says it is.
    Expect(fn(&str) -> bool, oneshot::Sender<Option<String>>),
    /// One was proven to be ours. If it is still there, it goes away.
    Cover,
}

/// The clipboard, given back when this is dropped.
pub(crate) struct Borrowed {
    /// Without it the thread gives the clipboard back.
    orders: mpsc::UnboundedSender<Order>,
    fate: watch::Receiver<Fate>,
    back: oneshot::Receiver<Back>,
    notice: Arc<std::sync::Mutex<Notice>>,
}

impl Borrowed {
    pub(crate) async fn take() -> Result<Self, WhyNot> {
        crate::session::reach("clipboard").map_err(WhyNot::Failed)?;
        Self::take_from(of_the_session()).await
    }

    async fn take_from(connect: impl FnOnce() -> Result<(Connection, PathBuf), String> + Send + 'static) -> Result<Self, WhyNot> {
        let (orders, orders_rx) = mpsc::unbounded_channel();
        let (seen, fate) = watch::channel(Fate::Waits);
        let (ready, is_ready) = oneshot::channel();
        let (tell_back, back) = oneshot::channel();
        std::thread::Builder::new()
            .name("dive-clipboard".into())
            .spawn(move || {
                let run = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(run) => run,
                    Err(err) => return drop(ready.send(Err(WhyNot::Failed(err.to_string())))),
                };
                let _in = run.enter();
                let mut desk = match connect().and_then(|(conn, phone)| Desk::open(conn, phone, Arc::new(seen))) {
                    Ok(desk) => desk,
                    Err(err) => return drop(ready.send(Err(WhyNot::Failed(err)))),
                };
                if Phone::at(&desk.phone) == Phone::Unknown {
                    return drop(ready.send(Err(WhyNot::ConnectUnsafe)));
                }
                let was = match desk.keep() {
                    Ok(was) => was,
                    Err(why) => return drop(ready.send(Err(why))),
                };
                // Nobody waits for it any more: nothing was put on the clipboard yet.
                if ready.send(Ok(Arc::clone(&desk.notice))).is_err() {
                    return;
                }
                run.block_on(desk.lend(orders_rx, was, tell_back));
            })
            .map_err(|e| WhyNot::Failed(e.to_string()))?;
        let all = tokio::time::timeout(PATIENCE * 2, is_ready).await;
        let notice = all.map_err(|_| WhyNot::CannotKeep("it takes too long to read".into()))?.map_err(|_| WhyNot::Failed("the clipboard thread ended".into()))??;
        Ok(Self { orders, fate, back, notice })
    }

    async fn paste(&mut self, text: &str, to: Program, still: impl Fn() -> Result<(), String>, press: impl AsyncFnOnce(Held) -> Result<(), String>) -> Went {
        if let Err(why) = self.offer(text, to).await {
            return Went::Not(why);
        }
        if let Err(why) = still() {
            return Went::Not(WhyNot::Stopped(why));
        }
        let pressing = Pressing { orders: self.orders.clone(), held: Held::default() };
        pressing.held.waits();
        if let Err(why) = self.pressing().await {
            return Went::Not(why);
        }
        pressing.held.goes();
        if let Err(why) = press(pressing.held.clone()).await {
            pressing.held.waits();
            return Went::Not(WhyNot::Failed(why));
        }
        // whatever was said while it waited, it is out now
        pressing.held.goes();
        drop(pressing);
        if self.was_read(hold()).await { Went::Read } else { Went::Unsure }
    }

    /// Puts `text` on the clipboard for the program `to`. When this returns it is there.
    pub(crate) async fn offer(&mut self, text: &str, to: Program) -> Result<(), WhyNot> {
        let (tell, there) = oneshot::channel();
        let _ = self.orders.send(Order::Offer(text.to_string(), to, tell));
        match tokio::time::timeout(PATIENCE, there).await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => Err(WhyNot::UserCopied),
            _ => Err(WhyNot::Failed("the clipboard does not answer".into())),
        }
    }

    /// Said before Ctrl+V goes out, for whoever sends it may be dropped while it does: from here on the text stays
    /// until it is read, or for [`hold`].
    pub(crate) async fn pressing(&mut self) -> Result<(), WhyNot> {
        let (tell, heard) = oneshot::channel();
        let _ = self.orders.send(Order::Pressed(tell));
        heard.await.map_err(|_| WhyNot::Failed("the clipboard thread ended".into()))?;
        if *self.fate.borrow() == Fate::Replaced {
            self.not_pressed();
            return Err(WhyNot::UserCopied);
        }
        Ok(())
    }

    /// It is certain that Ctrl+V did not go out.
    pub(crate) fn not_pressed(&self) {
        let _ = self.orders.send(Order::NotPressed);
    }

    /// Whether the program read the text after Ctrl+V, which went out just now.
    pub(crate) async fn was_read(&mut self, within: Duration) -> bool {
        let _ = self.orders.send(Order::Out);
        let fate = tokio::time::timeout(within, self.fate.wait_for(|fate| *fate != Fate::Waits)).await;
        fate.is_ok_and(|fate| fate.is_ok_and(|fate| *fate == Fate::Read))
    }

    /// Asked before the keys go out: the next text copied is ours to read when `is` says so. Any other, and
    /// silence, is `None`.
    pub(crate) fn expect(&self, is: fn(&str) -> bool, within: Duration) -> impl Future<Output = Option<String>> + use<> {
        // It is there before the keys go out, so whoever gets the copy finds it.
        if let Ok(mut notice) = self.notice.lock() {
            notice.asks(within);
        }
        let (reply, copied) = oneshot::channel();
        let _ = self.orders.send(Order::Expect(is, reply));
        async move { tokio::time::timeout(within, copied).await.ok()?.ok()? }
    }

    /// Whether a copy that came is the one asked for, and not one of the user: `proven` by what is in it, or because
    /// it came before. When it is not, to ask once more tells.
    pub(crate) fn is_ours(&self, copied: &str, proven: bool) -> bool {
        let Ok(mut notice) = self.notice.lock() else { return false };
        let sum = Notice::sum(copied.as_bytes());
        let ours = proven || notice.known.contains(&sum);
        if ours {
            notice.is_ours(sum);
            let _ = self.orders.send(Order::Cover);
        }
        ours
    }

    pub(crate) async fn give_back(self) -> Back {
        drop(self.orders);
        match tokio::time::timeout(hold() + PATIENCE, self.back).await {
            Ok(Ok(back)) => back,
            _ => Back::Failed,
        }
    }
}

/// What a source of ours hands out, and to whom.
struct Handout {
    formats: Formats,
    to: To,
}

#[derive(Clone)]
enum To {
    /// The one program that counts.
    One(Program, Seen),
    /// All but the program with this socket. This process borrows it again, so it is not kept from itself.
    AllBut(PathBuf),
    All,
}

/// Who sends copies to the phone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phone {
    Nobody,
    Is(Program),
    /// Somebody is there, or it cannot be told.
    Unknown,
}

impl Phone {
    /// Who listens on `socket` now, as the kernel says. Nothing is sent, so any version does. It needs a runtime.
    fn at(socket: &Path) -> Self {
        match std::os::unix::net::UnixStream::connect(socket) {
            Ok(line) => {
                let line = line.set_nonblocking(true).and_then(|()| UnixStream::from_std(line));
                let pid = line.and_then(|line| line.peer_cred()).ok().and_then(|cred| u32::try_from(cred.pid()?).ok());
                pid.filter(|pid| *pid > 0).and_then(Program::of).map_or(Self::Unknown, Self::Is)
            }
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => Self::Nobody,
            Err(_) => Self::Unknown,
        }
    }

    /// Whether it, or a program it started, may be at the other end of `pipe`.
    fn may_read(self, pipe: &std::fs::File) -> bool {
        match self {
            Self::Nobody => read_by(None, pipe),
            // it ended since, and what it started may still be there
            Self::Is(program) => Program::of(program.pid) != Some(program) || read_by(Some(program.pid), pipe),
            Self::Unknown => true,
        }
    }
}

/// A program that runs. Its number may be of another one later, so when it started is part of it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Program {
    pid: u32,
    started: u64,
}

impl Program {
    pub(crate) fn of(pid: u32) -> Option<Self> {
        Some(Self { pid, started: field(pid, 19)? })
    }

    /// Whether it is at the other end of `pipe`, and still the same program.
    fn reads(self, pipe: &std::fs::File) -> bool {
        reads(self.pid, pipe) && Self::of(self.pid) == Some(self)
    }
}

/// A number of `/proc/<pid>/stat`, see proc_pid_stat(5). The name before them may hold anything, and ends at the
/// last bracket.
fn field(pid: u32, at: usize) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?.1.split_whitespace().nth(at)?.parse().ok()
}

/// Whether `owner`, a program called [`PHONE`], or one they started, is at the other end of `pipe`.
fn read_by(owner: Option<u32>, pipe: &std::fs::File) -> bool {
    let Ok(all) = std::fs::read_dir("/proc") else { return true };
    let all: Vec<u32> = all.flatten().filter_map(|entry| entry.file_name().to_str()?.parse().ok()).collect();
    let mut family: Vec<u32> = all.iter().copied().filter(|pid| std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|comm| comm.trim_end() == PHONE)).collect();
    family.extend(owner);
    if family.is_empty() {
        return false;
    }
    let parents: Vec<(u32, u64)> = all.into_iter().filter_map(|pid| Some((pid, field(pid, 1)?))).collect();
    let mut at = 0;
    while let Some(parent) = family.get(at).copied() {
        if reads(parent, pipe) {
            return true;
        }
        let children = parents.iter().filter(|(pid, of)| *of == u64::from(parent) && !family.contains(pid)).map(|(pid, _)| *pid).collect::<Vec<_>>();
        family.extend(children);
        at += 1;
    }
    false
}

/// Whether the program `pid` is at the other end of `pipe`.
fn reads(pid: u32, pipe: &std::fs::File) -> bool {
    let Ok(ours) = pipe.metadata() else { return false };
    let name = format!("pipe:[{}]", ours.ino());
    std::fs::read_dir(format!("/proc/{pid}/fd")).is_ok_and(|all| {
        all.flatten().map(|fd| fd.path()).any(|fd| {
            // the end to read from, not the one to write to
            std::fs::read_link(&fd).is_ok_and(|link| link.as_os_str() == name.as_str()) && fd.symlink_metadata().is_ok_and(|link| link.permissions().mode() & 0o400 != 0)
        })
    })
}

#[derive(Default)]
struct State {
    /// Offers that were announced and are of no selection yet.
    offers: Vec<(Offer, Vec<String>)>,
    /// What is on the clipboard.
    now: Option<(Offer, Vec<String>)>,
    /// It changed since somebody looked.
    changed: bool,
    /// The source of ours that is on the clipboard.
    ours: Option<Source>,
    over: bool,
}

impl State {
    fn has(&self, mime: &str) -> bool {
        self.now.as_ref().is_some_and(|(_, mimes)| mimes.iter().any(|m| m.eq_ignore_ascii_case(mime)))
    }
}

struct Desk {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    manager: Manager,
    device: Device,
    seen: Seen,
    /// The socket of the program that sends copies to the phone.
    phone: PathBuf,
    notice: Arc<std::sync::Mutex<Notice>>,
    /// The sum of what is on the clipboard, when it is a copy that was asked for.
    top: Option<String>,
    /// What the user copied that was not asked for, when an answer that is still due could go over it.
    theirs: Option<Formats>,
}

impl Desk {
    fn open(conn: Connection, phone: PathBuf, seen: Seen) -> Result<Self, String> {
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let hand = queue.handle();
        let manager: Manager = globals.bind(&hand, 1..=1, ()).map_err(|_| "this compositor does not lend the clipboard")?;
        let seat: wl_seat::WlSeat = globals.bind(&hand, 1..=1, ()).map_err(|e| e.to_string())?;
        let device = manager.get_data_device(&seat, &hand, ());
        let mut state = State::default();
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        let notice = Arc::new(std::sync::Mutex::new(Notice::beside(&phone)));
        Ok(Self { conn, queue, state, manager, device, seen, phone, notice, top: None, theirs: None })
    }

    /// One format of what is on the clipboard now.
    fn receive(&self, mime: &str, most: usize) -> Result<Vec<u8>, Unkept> {
        let (offer, _) = self.state.now.as_ref().ok_or("nothing is on the clipboard")?;
        let (from, to) = std::io::pipe().map_err(|e| e.to_string())?;
        offer.receive(mime.to_string(), to.as_fd());
        self.conn.flush().map_err(|e| e.to_string())?;
        drop(to);
        let (done, all) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let read = from.take(most as u64 + 1).read_to_end(&mut bytes);
            let _ = done.send(read.map(|_| bytes));
        });
        let bytes = all.recv_timeout(PATIENCE).map_err(|_| "a program does not hand out what it copied")?.map_err(|e| e.to_string())?;
        if bytes.len() > most { Err(Unkept::TooBig) } else { Ok(bytes) }
    }

    /// All that is on the clipboard, in every format and in the same order. A secret is not even read.
    fn keep(&mut self) -> Result<Formats, WhyNot> {
        if self.state.has(OURS) {
            return Err(WhyNot::Failed("another text of the Dive is on the clipboard".into()));
        }
        let again = self.state.has(BACK);
        if self.state.has(SECRET.0) && !again {
            return Err(WhyNot::Secret);
        }
        self.state.changed = false;
        let mut all = self.all().map_err(WhyNot::CannotKeep)?;
        // A program that ends while it hands something out leaves half of it, which looks like all of it.
        self.queue.roundtrip(&mut self.state).map_err(|e| WhyNot::Failed(e.to_string()))?;
        if self.state.changed {
            return Err(WhyNot::CannotKeep("it changed while it was read".into()));
        }
        if again {
            // It was handed out by this process, and a text that came empty was kept from the phone by mistake.
            if all.iter().any(|(mime, bytes)| bytes.is_empty() && TEXTS.contains(&mime.as_str())) {
                return Err(WhyNot::CannotKeep("what was given back before does not come out whole".into()));
            }
            all.retain(|(mime, _)| mime != BACK && !mime.eq_ignore_ascii_case(SECRET.0));
        }
        Ok(all)
    }

    fn all(&self) -> Result<Formats, Unkept> {
        let Some((_, mimes)) = &self.state.now else { return Ok(Vec::new()) };
        let has = |wanted: &[&str]| mimes.iter().any(|mime| wanted.contains(&mime.as_str()));
        if has(&PORTAL) && !has(&FILES) {
            return Err("the program that copied these files hands them out itself".into());
        }
        let mut room = MOST_BYTES;
        let mut all = Vec::new();
        for mime in mimes.iter().filter(|mime| !NO_FORMATS.contains(&mime.as_str()) && !PORTAL.contains(&mime.as_str())) {
            let bytes = self.receive(mime, room)?;
            room -= bytes.len();
            all.push((mime.clone(), bytes.into()));
        }
        Ok(all)
    }

    /// Puts `formats` on it, with the mark of a secret and `mark` when there is one, and hears what the compositor says
    /// to that.
    fn put(&mut self, mut formats: Formats, mark: Option<&str>, to: To) -> bool {
        self.top = None;
        // Nothing was there, so nothing is there again.
        if formats.is_empty() {
            self.device.set_selection(None);
            self.state.ours = None;
        } else {
            if let Some(mark) = mark {
                formats.push((SECRET.0.into(), SECRET.1.as_bytes().into()));
                formats.push((mark.into(), Vec::new().into()));
            }
            let mimes: Vec<String> = formats.iter().map(|(mime, _)| mime.clone()).collect();
            let source = self.manager.create_data_source(&self.queue.handle(), Handout { formats, to });
            mimes.into_iter().for_each(|mime| source.offer(mime));
            self.device.set_selection(Some(&source));
            self.state.ours = Some(source);
        }
        self.queue.roundtrip(&mut self.state).is_ok()
    }

    /// Carries out orders until there is nobody to give any, and then gives `was` back.
    async fn lend(mut self, mut orders: mpsc::UnboundedReceiver<Order>, was: Formats, tell: oneshot::Sender<Back>) {
        let Ok(fd) = self.conn.as_fd().try_clone_to_owned() else { return };
        let line = std::os::unix::net::UnixStream::from(fd);
        let Ok(line) = line.set_nonblocking(true).and_then(|()| UnixStream::from_std(line)) else { return };
        let mut fate = self.seen.subscribe();
        let (mut offered, mut pressing, mut stays, mut asked) = (false, false, None::<tokio::time::Instant>, None::<Asked>);
        loop {
            tokio::select! {
                biased;
                more = self.wait(&line) => if !more { return },
                order = orders.recv() => match order {
                    Some(Order::Offer(text, to, there)) => {
                        // What was copied a moment ago may not have been told yet.
                        let free = self.queue.roundtrip(&mut self.state).is_ok() && !self.look(&mut asked);
                        if free {
                            let text: Arc<[u8]> = text.into_bytes().into();
                            let formats = TEXTS.iter().map(|mime| ((*mime).to_string(), Arc::clone(&text))).collect();
                            offered = true;
                            if !self.put(formats, Some(OURS), To::One(to, Arc::clone(&self.seen))) {
                                return;
                            }
                        }
                        let _ = there.send(free && !self.look(&mut asked));
                    }
                    Some(Order::Pressed(heard)) => {
                        (pressing, stays) = (true, Some(tokio::time::Instant::now() + hold()));
                        // what was read before Ctrl+V was not read because of it
                        self.seen.send_if_modified(|fate| *fate == Fate::Read && { *fate = Fate::Waits; true });
                        let _ = heard.send(());
                    }
                    Some(Order::Out) => (pressing, stays) = (false, Some(tokio::time::Instant::now() + hold())),
                    Some(Order::NotPressed) => (pressing, stays) = (false, None),
                    Some(Order::Expect(is, reply)) => {
                        // the copy takes the place of the text, and of what the user had
                        (offered, pressing, stays) = (true, false, None);
                        asked = Some((is, Some(reply)));
                    }
                    Some(Order::Cover) => {}
                    None => break,
                },
            }
            self.look(&mut asked);
        }
        // The request ended while Ctrl+V was on its way: it may go out only now.
        if pressing {
            stays = Some(tokio::time::Instant::now() + hold());
        }
        while let Some(until) = stays
            && *fate.borrow_and_update() == Fate::Waits
        {
            tokio::select! {
                more = self.wait(&line) => if !more { return },
                _ = fate.changed() => {}
                () = tokio::time::sleep_until(until) => break,
            }
            self.look(&mut asked);
        }
        if self.queue.roundtrip(&mut self.state).is_err() {
            return;
        }
        if self.look(&mut asked) {
            let _ = tell.send(Back::UserCopied);
            if let Some(theirs) = self.theirs.take() {
                // The answer may be over it already.
                self.state.changed = true;
                self.stays(theirs, None, &line).await;
            }
            return;
        }
        if !offered {
            let _ = tell.send(Back::Untouched);
            return;
        }
        let theirs = self.notice.lock().ok().and_then(|mut notice| notice.ends());
        // What the user copied meanwhile is a new copy: no mark, and for all. A history that missed it has it now.
        let (what, back, mark) = theirs.map_or((was, Back::Restored, Some(BACK)), |theirs| (theirs, Back::UserCopied, None));
        let there = self.give(what.clone(), mark);
        let _ = tell.send(if there { back } else { Back::Failed });
        self.stays(what, mark, &line).await;
    }

    fn give(&mut self, what: Formats, mark: Option<&str>) -> bool {
        let empty = what.is_empty();
        let to = if mark.is_some() { To::AllBut(self.phone.clone()) } else { To::All };
        self.put(what, mark, to) && if empty { self.state.now.is_none() } else { self.state.ours.is_some() }
    }

    /// Hands out `what` for as long as it is there. A key that went out before may still be answered: that goes over
    /// it, is known by its sum, and `what` comes back.
    async fn stays(&mut self, mut what: Formats, mut mark: Option<&str>, line: &UnixStream) {
        let until = tokio::time::Instant::now() + LATE;
        // What was put there last is told as a change as well.
        self.state.changed &= self.state.ours.is_none() && !what.is_empty();
        loop {
            let due = tokio::time::Instant::now() < until && self.notice.lock().is_ok_and(|notice| notice.left > 0 && !notice.known.is_empty());
            if self.state.ours.is_none() && !due {
                return;
            }
            if !self.state.changed {
                tokio::select! {
                    more = self.wait(line) => if !more { return },
                    () = tokio::time::sleep_until(until), if due => {}
                }
                continue;
            }
            // That ours is gone from there comes with it, or right after it.
            if self.queue.roundtrip(&mut self.state).is_err() {
                return;
            }
            self.state.changed = false;
            if self.state.ours.is_some() {
                continue;
            }
            if !due || self.state.has(SECRET.0) {
                return;
            }
            let text = TEXTS.iter().find(|mime| self.state.has(mime)).and_then(|mime| self.receive(mime, MOST_BYTES).ok());
            if text.is_some_and(|text| self.notice.lock().is_ok_and(|mut notice| notice.is_late(&text))) {
                if self.is_still_there() {
                    if !self.give(what.clone(), mark) {
                        return;
                    }
                    self.state.changed = false;
                }
                continue;
            }
            // The user copied once more: that is what stays now.
            match self.all() {
                Ok(all) if !all.is_empty() => (what, mark) = (all, None),
                _ => return,
            }
        }
    }

    /// Whether nobody copied since this was looked at last. Asked right before something of ours goes over it.
    fn is_still_there(&mut self) -> bool {
        self.queue.roundtrip(&mut self.state).is_ok() && !self.state.changed
    }

    /// Whether the user copied something, or emptied it, since all was read. What was asked for is handed out, and
    /// covered once it is proven to be ours.
    fn look(&mut self, asked: &mut Option<Asked>) -> bool {
        // One may come while another is read.
        while std::mem::take(&mut self.state.changed) {
            self.top = None;
            if self.state.has(OURS) || *self.seen.borrow() == Fate::Replaced {
                continue;
            }
            // Excalidraw marks nothing as a secret, so what is marked is of the user and is not even read.
            let may_be_read = !self.state.has(SECRET.0);
            let waits = may_be_read && self.notice.lock().is_ok_and(|notice| notice.waits());
            let copied = asked.as_mut().filter(|_| waits).and_then(|(is, reply)| {
                let text = TEXTS.iter().find(|mime| self.state.has(mime)).and_then(|mime| self.receive(mime, MOST_BYTES).ok());
                let text = text.and_then(|bytes| String::from_utf8(bytes).ok()).filter(|text| is(text));
                Some((text?, reply.take()))
            });
            // One that comes when nobody waits for it any more was asked for all the same.
            if let Some((text, reply)) = copied {
                let formats = self.whole(&text);
                self.top = self.notice.lock().ok().map(|mut notice| notice.came(text.as_bytes(), formats));
                if let Some(reply) = reply {
                    let _ = reply.send(Some(text));
                }
            } else {
                // Who waits for ours hears that it did not come.
                drop(asked.as_mut().and_then(|(_, reply)| reply.take()));
                let due = self.notice.lock().is_ok_and(|notice| notice.left > 0 && !notice.known.is_empty());
                self.theirs = if due && may_be_read { self.all().ok().filter(|all| !all.is_empty()) } else { None };
                self.seen.send_replace(Fate::Replaced);
                if let Ok(mut notice) = self.notice.lock() {
                    drop(notice.ends());
                }
            }
        }
        if *self.seen.borrow() == Fate::Replaced {
            return true;
        }
        let proven = self.top.as_ref().is_some_and(|top| self.notice.lock().is_ok_and(|notice| notice.known.contains(top)));
        if proven {
            if self.queue.roundtrip(&mut self.state).is_err() {
                return false;
            }
            if self.state.changed {
                return self.look(asked);
            }
            let empty: Formats = TEXTS.iter().map(|mime| ((*mime).to_string(), Vec::new().into())).collect();
            self.put(empty, Some(OURS), To::AllBut(self.phone.clone()));
            // Somebody may have copied right after it; otherwise it is our own, and there is nothing to look at.
            self.state.changed &= !self.state.has(OURS);
            return self.state.changed && self.look(asked);
        }
        false
    }

    /// Every format of a copy whose text is `text`. When another copy came before all was read, what is missing is
    /// empty: a text is then the one that was read, and anything else is left out.
    fn whole(&self, text: &str) -> Formats {
        let text: Arc<[u8]> = text.as_bytes().into();
        let mut all = self.all().unwrap_or_default();
        for (_, bytes) in all.iter_mut().filter(|(mime, bytes)| bytes.is_empty() && TEXTS.contains(&mime.as_str())) {
            *bytes = Arc::clone(&text);
        }
        all.retain(|(_, bytes)| !bytes.is_empty());
        if all.is_empty() {
            all = TEXTS.iter().take(2).map(|mime| ((*mime).to_string(), Arc::clone(&text))).collect();
        }
        all
    }

    /// Handles what the compositor says, and returns after it said something. `false` when it is gone.
    async fn wait(&mut self, line: &UnixStream) -> bool {
        match self.queue.dispatch_pending(&mut self.state) {
            Ok(0) => {}
            Ok(_) => return !self.state.over,
            Err(_) => return false,
        }
        if self.conn.flush().is_err() {
            return false;
        }
        let Some(guard) = self.queue.prepare_read() else { return true };
        if line.readable().await.is_err() {
            return false;
        }
        let read = line.try_io(Interest::READABLE, || match guard.read() {
            Ok(_) => Ok(()),
            Err(WaylandError::Io(err)) => Err(err),
            Err(err) => Err(std::io::Error::other(err)),
        });
        // nothing to read after all is no error
        if read.is_err_and(|err| err.kind() != std::io::ErrorKind::WouldBlock) {
            return false;
        }
        self.queue.dispatch_pending(&mut self.state).is_ok() && !self.state.over
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<Manager, ()> for State {
    fn event(_: &mut Self, _: &Manager, _: manager::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<Device, ()> for State {
    fn event(state: &mut Self, _: &Device, event: device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            device::Event::DataOffer { id } => state.offers.push((id, Vec::new())),
            device::Event::Selection { id } => {
                let new = id.and_then(|id| state.offers.iter().position(|(offer, _)| *offer == id)).map(|at| state.offers.remove(at));
                if let Some((old, _)) = std::mem::replace(&mut state.now, new) {
                    old.destroy();
                }
                state.changed = true;
            }
            // of the middle button: not touched
            device::Event::PrimarySelection { id: Some(id) } => {
                state.offers.retain(|(offer, _)| *offer != id);
                id.destroy();
            }
            device::Event::Finished => state.over = true,
            _ => {}
        }
    }

    event_created_child!(Self, Device, [device::EVT_DATA_OFFER_OPCODE => (Offer, ())]);
}

impl Dispatch<Offer, ()> for State {
    fn event(state: &mut Self, offer: &Offer, event: offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let offer::Event::Offer { mime_type } = event
            && let Some((_, mimes)) = state.offers.iter_mut().find(|(known, _)| known == offer)
        {
            mimes.push(mime_type);
        }
    }
}

impl Dispatch<Source, Handout> for State {
    fn event(state: &mut Self, source: &Source, event: source::Event, handout: &Handout, _: &Connection, _: &QueueHandle<Self>) {
        match event {
            source::Event::Send { mime_type, fd } => {
                let Some((_, bytes)) = handout.formats.iter().find(|(mime, _)| *mime == mime_type) else { return };
                let (bytes, to) = (Arc::clone(bytes), handout.to.clone());
                let is_text = TEXTS.contains(&mime_type.as_str());
                // Now and not once before: it may have started since.
                let phone = if let To::AllBut(socket) = &to { Phone::at(socket) } else { Phone::Nobody };
                // Whoever reads slowly must not hold up the rest.
                std::thread::spawn(move || {
                    let mut pipe = std::fs::File::from(fd);
                    // Who it is not for finds it empty. The marks are for all.
                    let for_them = match &to {
                        To::One(program, _) => !is_text || program.reads(&pipe),
                        To::All => true,
                        To::AllBut(_) => mime_type == SECRET.0 || mime_type == BACK || reads(std::process::id(), &pipe) || !phone.may_read(&pipe),
                    };
                    if !for_them {
                        return;
                    }
                    if pipe.write_all(&bytes).is_ok()
                        && is_text
                        && let To::One(_, seen) = to
                    {
                        seen.send_if_modified(|fate| *fate == Fate::Waits && { *fate = Fate::Read; true });
                    }
                });
            }
            source::Event::Cancelled => {
                state.ours.take_if(|ours| ours.id() == source.id());
                source.destroy();
            }
            _ => {}
        }
    }
}

/// For a test by hand, in a virtual machine: the sockets of its session, by name.
#[cfg(test)]
pub(crate) async fn borrow_at(wayland: PathBuf, phone: PathBuf) -> Result<Borrowed, WhyNot> {
    let end = move || std::os::unix::net::UnixStream::connect(wayland).map_err(|e| e.to_string());
    Borrowed::take_from(move || Ok((Connection::from_socket(end()?).map_err(|e| e.to_string())?, phone))).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream as Line;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc as std_mpsc;
    use std::time::Instant;
    use wayland_protocols::ext::data_control::v1::server::{
        ext_data_control_device_v1::{self as s_device, ExtDataControlDeviceV1 as SDevice},
        ext_data_control_manager_v1::{self as s_manager, ExtDataControlManagerV1 as SManager},
        ext_data_control_offer_v1::{self as s_offer, ExtDataControlOfferV1 as SOffer},
        ext_data_control_source_v1::{self as s_source, ExtDataControlSourceV1 as SSource},
    };
    use wayland_server::protocol::wl_seat as s_seat;
    use wayland_server::{Client, DataInit, Display, DisplayHandle, Resource, backend::ClientData};

    /// What a program copied, and how it hands it out.
    #[derive(Clone)]
    enum Content {
        Nothing,
        App(Vec<(String, Vec<u8>)>),
        /// It never answers.
        Mute(Vec<String>),
        /// It ends in the middle of the answer.
        Dies(Vec<String>),
        /// The user copies the second right after the first was handed out.
        Then(Vec<(String, Vec<u8>)>, Vec<(String, Vec<u8>)>),
        Client(SSource),
    }

    /// The compositor, with the clipboard and the programs around the Dive.
    struct World {
        content: Content,
        device: Option<SDevice>,
        /// How many times the Dive put something on it.
        put: usize,
    }

    struct Nobody;
    impl ClientData for Nobody {}

    /// The formats a source of the Dive announced.
    type Announced = std::sync::Mutex<Vec<String>>;

    impl World {
        fn mimes(&self) -> Vec<String> {
            match &self.content {
                Content::Nothing => Vec::new(),
                Content::App(all) | Content::Then(all, _) => all.iter().map(|(mime, _)| mime.clone()).collect(),
                Content::Mute(mimes) | Content::Dies(mimes) => mimes.clone(),
                Content::Client(source) => source.data::<Announced>().unwrap().lock().unwrap().clone(),
            }
        }

        /// Tells the Dive what is on the clipboard now, as a compositor does after every change.
        fn tell(&self, hand: &DisplayHandle) {
            let Some(device) = &self.device else { return };
            let mimes = self.mimes();
            if mimes.is_empty() {
                return device.selection(None);
            }
            let offer = device.client().unwrap().create_resource::<SOffer, (), Self>(hand, 1, ()).unwrap();
            device.data_offer(&offer);
            mimes.into_iter().for_each(|mime| offer.offer(mime));
            device.selection(Some(&offer));
        }

        fn copy(&mut self, content: Content, hand: &DisplayHandle) {
            if let Content::Client(source) = std::mem::replace(&mut self.content, content) {
                source.cancelled();
            }
            self.tell(hand);
        }
    }

    impl wayland_server::GlobalDispatch<SManager, ()> for World {
        fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, new: wayland_server::New<SManager>, _: &(), init: &mut DataInit<'_, Self>) {
            init.init(new, ());
        }
    }

    impl wayland_server::GlobalDispatch<s_seat::WlSeat, ()> for World {
        fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, new: wayland_server::New<s_seat::WlSeat>, _: &(), init: &mut DataInit<'_, Self>) {
            init.init(new, ());
        }
    }

    impl wayland_server::Dispatch<s_seat::WlSeat, ()> for World {
        fn request(_: &mut Self, _: &Client, _: &s_seat::WlSeat, _: s_seat::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
    }

    impl wayland_server::Dispatch<SManager, ()> for World {
        fn request(world: &mut Self, _: &Client, _: &SManager, request: s_manager::Request, _: &(), hand: &DisplayHandle, init: &mut DataInit<'_, Self>) {
            match request {
                s_manager::Request::CreateDataSource { id } => drop(init.init(id, Announced::default())),
                s_manager::Request::GetDataDevice { id, .. } => {
                    world.device = Some(init.init(id, ()));
                    world.tell(hand);
                }
                _ => {}
            }
        }
    }

    impl wayland_server::Dispatch<SSource, Announced> for World {
        fn request(_: &mut Self, _: &Client, _: &SSource, request: s_source::Request, announced: &Announced, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
            if let s_source::Request::Offer { mime_type } = request {
                announced.lock().unwrap().push(mime_type);
            }
        }
    }

    impl wayland_server::Dispatch<SDevice, ()> for World {
        fn request(world: &mut Self, _: &Client, _: &SDevice, request: s_device::Request, _: &(), hand: &DisplayHandle, _: &mut DataInit<'_, Self>) {
            if let s_device::Request::SetSelection { source } = request {
                world.put += 1;
                world.copy(source.map_or(Content::Nothing, Content::Client), hand);
            }
        }
    }

    impl wayland_server::Dispatch<SOffer, ()> for World {
        fn request(world: &mut Self, _: &Client, _: &SOffer, request: s_offer::Request, _: &(), hand: &DisplayHandle, _: &mut DataInit<'_, Self>) {
            let s_offer::Request::Receive { mime_type, fd } = request else { return };
            match &world.content {
                Content::App(all) => {
                    let bytes = all.iter().find(|(mime, _)| *mime == mime_type).unwrap().1.clone();
                    std::thread::spawn(move || std::fs::File::from(fd).write_all(&bytes));
                }
                Content::Then(all, next) => {
                    let (bytes, next) = (all.iter().find(|(mime, _)| *mime == mime_type).unwrap().1.clone(), next.clone());
                    std::fs::File::from(fd).write_all(&bytes).unwrap();
                    world.copy(Content::App(next), hand);
                }
                Content::Mute(_) => std::mem::forget(fd),
                Content::Dies(_) => {
                    std::fs::File::from(fd).write_all(b"half of ").unwrap();
                    world.copy(Content::Nothing, hand);
                }
                Content::Client(source) => source.send(mime_type, fd.as_fd()),
                Content::Nothing => {}
            }
        }
    }

    type Work = Box<dyn FnOnce(&mut World, &DisplayHandle) + Send>;

    /// A compositor of this test alone. The Dive gets its end of the connection by hand: there is no
    /// socket with a name, and nobody looks at `WAYLAND_DISPLAY`.
    struct Fake {
        work: std_mpsc::Sender<Work>,
        end: Option<Line>,
        /// Where the socket of the phone is. Mostly there is none.
        phone: PathBuf,
    }

    impl Fake {
        fn with(content: Content) -> Self {
            let (ours, end) = Line::pair().unwrap();
            let (work, todo) = std_mpsc::channel::<Work>();
            std::thread::spawn(move || {
                let mut display = Display::<World>::new().unwrap();
                let mut hand = display.handle();
                hand.create_global::<World, SManager, ()>(1, ());
                hand.create_global::<World, s_seat::WlSeat, ()>(1, ());
                hand.insert_client(ours, Arc::new(Nobody)).unwrap();
                let mut world = World { content, device: None, put: 0 };
                loop {
                    match todo.recv_timeout(Duration::from_millis(2)) {
                        Ok(work) => work(&mut world, &hand),
                        Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std_mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                    let _ = display.dispatch_clients(&mut world);
                    let _ = display.flush_clients();
                }
            });
            Self { work, end: Some(end), phone: std::env::temp_dir().join("dive-no-lumed.sock") }
        }

        /// The connection of the Dive to this compositor.
        fn connect(&mut self) -> impl FnOnce() -> Result<(Connection, PathBuf), String> + Send + 'static + use<> {
            let (end, phone) = (self.end.take().unwrap(), self.phone.clone());
            move || Connection::from_socket(end).map(|conn| (conn, phone)).map_err(|e| e.to_string())
        }

        /// What a program of its own gets when it asks for the text, as a history or the phone does.
        fn watcher_reads(&self) -> Vec<u8> {
            self.is_read_by(Path::new("cat"))
        }

        fn is_read_by(&self, program: &Path) -> Vec<u8> {
            let (from, to) = std::io::pipe().unwrap();
            let cat = std::process::Command::new(program).stdin(from).stdout(std::process::Stdio::piped()).spawn().unwrap();
            self.send("text/plain;charset=utf-8", to);
            cat.wait_with_output().unwrap().stdout
        }

        /// This process reads the text: it is the program of the window when its number is given.
        fn window_reads(&self) -> Vec<u8> {
            let (mut from, to) = std::io::pipe().unwrap();
            self.send("text/plain;charset=utf-8", to);
            let mut bytes = Vec::new();
            from.read_to_end(&mut bytes).unwrap();
            bytes
        }

        fn send(&self, mime: &str, to: std::io::PipeWriter) {
            let mime = mime.to_string();
            self.ask(move |world, _| match &world.content {
                Content::Client(source) => source.send(mime, to.as_fd()),
                Content::App(all) => (&to).write_all(&all.iter().find(|(m, _)| *m == mime).unwrap().1).unwrap(),
                _ => {}
            });
        }

        fn puts(&self) -> usize {
            self.ask(|world, _| world.put)
        }

        fn ask<T: Send + 'static>(&self, work: impl FnOnce(&mut World, &DisplayHandle) -> T + Send + 'static) -> T {
            let (tx, rx) = std_mpsc::channel();
            self.work.send(Box::new(move |world, hand| drop(tx.send(work(world, hand))))).unwrap();
            rx.recv_timeout(Duration::from_secs(5)).expect("the compositor of the test answers")
        }

        fn copy(&self, content: Content) {
            self.ask(move |world, hand| world.copy(content, hand));
        }

        /// What another program gets when it pastes: every format, in order.
        fn pasted(&self) -> Vec<(String, Vec<u8>)> {
            let (mimes, whole) = self.ask(|world, _| (world.mimes(), if let Content::App(all) = &world.content { Some(all.clone()) } else { None }));
            whole.unwrap_or_else(|| {
                mimes.into_iter().map(|mime| {
                    let (mut from, to) = std::io::pipe().unwrap();
                    let wanted = mime.clone();
                    self.ask(move |world, _| if let Content::Client(source) = &world.content { source.send(wanted, to.as_fd()) });
                    let mut bytes = Vec::new();
                    from.read_to_end(&mut bytes).unwrap();
                    (mime, bytes)
                }).collect()
            })
        }

        /// All of `was` is there, and marked so that no history takes it for a new copy.
        async fn comes_back(&self, was: &[(String, Vec<u8>)]) {
            let mut was = was.to_vec();
            if !was.is_empty() {
                was.extend(formats(&[("x-kde-passwordManagerHint", b"secret"), (BACK, b"")]));
            }
            let until = Instant::now() + Duration::from_secs(5);
            while self.ask(|world, _| world.mimes()) != was.iter().map(|(mime, _)| mime.clone()).collect::<Vec<_>>() {
                assert!(Instant::now() < until, "it has {:?}", self.ask(|world, _| world.mimes()));
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // the bytes too, and not once only
            for _ in 0..2 {
                assert!(self.pasted() == was, "what came back is not what was there");
            }
        }
    }

    fn formats(all: &[(&str, &[u8])]) -> Vec<(String, Vec<u8>)> {
        all.iter().map(|(mime, bytes)| ((*mime).to_string(), bytes.to_vec())).collect()
    }

    /// Each kind of thing somebody may have copied.
    #[allow(clippy::type_complexity)]
    fn things() -> Vec<(&'static str, Vec<(String, Vec<u8>)>)> {
        let big: Vec<u8> = (0..9_000_000_u32).map(|n| (n % 251) as u8).collect();
        vec![
            ("nothing", Vec::new()),
            ("a text", formats(&[("text/plain;charset=utf-8", "coração".as_bytes()), ("text/plain", b"coracao"), ("text/html", "<b>coração</b>".as_bytes())])),
            ("a picture", formats(&[("image/png", &[0x89, b'P', b'N', b'G', 0, 255, 10, 13]), ("image/bmp", &[0; 4096])])),
            ("files that were cut", formats(&[("x-special/gnome-copied-files", b"cut\nfile:///a"), ("text/uri-list", b"file:///a\r\n")])),
            ("an empty format", formats(&[("text/plain", b""), ("application/x-own", b"x")])),
            ("something big", vec![("image/tiff".to_string(), big)]),
        ]
    }

    const OLD: &[u8] = "coração".as_bytes();

    fn old() -> Vec<(String, Vec<u8>)> {
        things().remove(1).1
    }

    /// Ctrl+V, and the window reads right after it.
    async fn press(fake: &Fake, pressed: &AtomicUsize) -> Result<(), String> {
        pressed.fetch_add(1, Ordering::SeqCst);
        assert_eq!(fake.window_reads(), TEXT.as_bytes());
        Ok(())
    }

    const TEXT: &str = "linha um\nlinha dois\n\tação";

    fn me() -> Program {
        Program::of(std::process::id()).unwrap()
    }

    async fn soon<T>(test: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(20), test).await.expect("the test ends")
    }

    #[tokio::test]
    async fn the_text_is_read_and_all_that_was_there_comes_back() {
        for (what, was) in things() {
            soon(async {
                let mut fake = Fake::with(if was.is_empty() { Content::Nothing } else { Content::App(was.clone()) });
                let pressed = AtomicUsize::new(0);
                let connect = fake.connect();
                let pasted = paste_through(connect, TEXT, me(), || Ok(()), async |_| press(&fake, &pressed).await).await;
                assert_eq!(pasted, Pasted { went: Went::Read, back: Back::Restored }, "{what}");
                assert_eq!((pressed.into_inner(), fake.puts()), (1, 2), "{what}");
                fake.comes_back(&was).await;
            })
            .await;
        }
    }

    /// The mark on what was given back is ours: it can be borrowed again, and does not pile up.
    #[tokio::test]
    async fn it_works_twice_in_a_row() {
        soon(async {
            let given: Vec<_> = old().into_iter().chain(formats(&[("x-kde-passwordManagerHint", b"secret"), (BACK, b"")])).collect();
            let mut fake = Fake::with(Content::App(given));
            let connect = fake.connect();
            let pasted = paste_through(connect, TEXT, me(), || Ok(()), async |_| press(&fake, &AtomicUsize::new(0)).await).await;
            assert_eq!(pasted, Pasted { went: Went::Read, back: Back::Restored });
            fake.comes_back(&old()).await;
        })
        .await;
    }

    #[tokio::test]
    async fn a_secret_and_what_cannot_be_kept_are_not_touched() {
        let mimes = || vec!["text/plain".to_string(), "image/png".to_string()];
        let secret = |hint: &str| Content::App(formats(&[("text/plain;charset=utf-8", b"hunter2"), (hint, b"secret")]));
        let keep = |why: &str| WhyNot::CannotKeep(why.into());
        let portal = || vec!["application/vnd.portal.filetransfer".to_string(), "text/plain;charset=utf-8".to_string()];
        for (content, why) in [
            (secret("x-kde-passwordManagerHint"), WhyNot::Secret),
            (secret("X-KDE-PasswordManagerHint"), WhyNot::Secret),
            // it would never answer, so nothing of a secret was even asked for
            (Content::Mute(vec!["text/plain".into(), "x-kde-passwordManagerHint".into()]), WhyNot::Secret),
            (Content::Mute(mimes()), keep("a program does not hand out what it copied")),
            (Content::Mute(portal()), keep("the program that copied these files hands them out itself")),
            (Content::Dies(mimes()), keep("it changed while it was read")),
            (Content::App(vec![("image/bmp".into(), vec![1; MOST_BYTES + 1])]), WhyNot::CannotKeep(Unkept::TooBig)),
            (Content::App(formats(&[("text/plain", b"x"), (OURS, b"")])), WhyNot::Failed("another text of the Dive is on the clipboard".into())),
        ] {
            soon(async {
                let mut fake = Fake::with(content);
                let pressed = AtomicUsize::new(0);
                let connect = fake.connect();
                let pasted = paste_through(connect, TEXT, me(), || Ok(()), async |_| press(&fake, &pressed).await).await;
                assert_eq!(pasted, Pasted { went: Went::Not(why), back: Back::Untouched });
                tokio::time::sleep(Duration::from_millis(50)).await;
                assert_eq!((pressed.into_inner(), fake.puts()), (0, 0));
            })
            .await;
        }
    }

    /// Histories and the phone look at every copy: before Ctrl+V, and after it but before the window.
    #[tokio::test]
    async fn whoever_watches_the_clipboard_gets_nothing_and_does_not_count() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            let connect = fake.connect();
            let still = || {
                if fake.puts() > 0 {
                    assert_eq!(fake.watcher_reads(), b"");
                }
                Ok(())
            };
            let pasted = paste_through(connect, TEXT, me(), still, async |_| {
                assert_eq!(fake.watcher_reads(), b"");
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert_eq!(fake.puts(), 1, "it stays for the window");
                assert_eq!(fake.window_reads(), TEXT.as_bytes());
                Ok(())
            })
            .await;
            assert_eq!(pasted, Pasted { went: Went::Read, back: Back::Restored });
            // what is given back is for all, and marked
            assert_eq!(fake.watcher_reads(), OLD);
            fake.comes_back(&old()).await;
        })
        .await;
    }

    /// Only another program read, here one that the program of the window started: a watcher or a helper of it.
    /// Nobody knows of a paste then, and the text stayed as long as it has to.
    #[tokio::test]
    async fn a_watcher_alone_is_not_the_window() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            let (connect, start) = (fake.connect(), Instant::now());
            let pasted = paste_through(connect, TEXT, me(), || Ok(()), async |_| {
                assert_eq!(fake.watcher_reads(), b"");
                Ok(())
            }).await;
            assert_eq!(pasted, Pasted { went: Went::Unsure, back: Back::Restored });
            assert!(start.elapsed() >= hold());
            fake.comes_back(&old()).await;
        })
        .await;
    }

    /// Another program than the one of the window, even when it reads as the window would.
    #[tokio::test]
    async fn the_text_is_for_the_program_of_the_window_only() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            let connect = fake.connect();
            let other = Program::of(std::os::unix::process::parent_id()).unwrap();
            let pasted = paste_through(connect, TEXT, other, || Ok(()), async |_| {
                assert_eq!(fake.window_reads(), b"");
                Ok(())
            }).await;
            assert_eq!(pasted, Pasted { went: Went::Unsure, back: Back::Restored });
        })
        .await;
    }

    /// The program of the window ended, and its number is now of another one.
    #[tokio::test]
    async fn the_number_of_a_program_that_ended_gets_nothing() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            let connect = fake.connect();
            let ended = Program { started: me().started - 1, ..me() };
            let pasted = paste_through(connect, TEXT, ended, || Ok(()), async |_| {
                assert_eq!(fake.window_reads(), b"");
                Ok(())
            })
            .await;
            assert_eq!(pasted, Pasted { went: Went::Unsure, back: Back::Restored });
        })
        .await;
        let mut child = std::process::Command::new("true").spawn().unwrap();
        child.wait().unwrap();
        assert_eq!(Program::of(child.id()), None);
    }

    /// It sends whatever it reads to the phone, in some versions even a secret.
    #[tokio::test]
    async fn what_is_given_back_does_not_go_to_the_phone() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            let connect = fake.connect();
            let pasted = paste_through(connect, TEXT, me(), || Ok(()), async |_| press(&fake, &AtomicUsize::new(0)).await).await;
            assert_eq!(pasted, Pasted { went: Went::Read, back: Back::Restored });
            let dir = std::env::temp_dir().join(format!("dive-area-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            // the program is named after its file, and `cat` is one it starts
            let phone = dir.join(PHONE);
            std::fs::write(&phone, "#!/bin/sh\ncat <&0; true\n").unwrap();
            std::fs::set_permissions(&phone, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(fake.is_read_by(&phone), b"");
            assert_eq!(fake.watcher_reads(), OLD, "anybody else may paste it");
            fake.comes_back(&old()).await;
            std::fs::remove_dir_all(&dir).unwrap();
        })
        .await;
    }

    /// It is known by its socket, whatever its name, and also when it starts only after the paste.
    #[tokio::test]
    async fn whoever_owns_the_socket_of_the_phone_finds_it_empty() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            fake.phone = std::env::temp_dir().join(format!("dive-phone-{}.sock", std::process::id()));
            let connect = fake.connect();
            let pasted = paste_through(connect, TEXT, me(), || Ok(()), async |_| press(&fake, &AtomicUsize::new(0)).await).await;
            assert_eq!(pasted, Pasted { went: Went::Read, back: Back::Restored });
            assert_eq!(fake.window_reads(), OLD, "nobody is there yet");
            // this process is the phone now, and `cat` is one it starts
            let phone = std::os::unix::net::UnixListener::bind(&fake.phone).unwrap();
            assert_eq!(fake.watcher_reads(), b"");
            assert_eq!(fake.window_reads(), OLD, "the Dive borrows it again, and must not take nothing for it");
            drop(phone);
            assert_eq!(fake.window_reads(), OLD, "it ended, and its file is still there");
            std::fs::remove_file(&fake.phone).unwrap();
            fake.comes_back(&old()).await;
        })
        .await;
    }

    #[tokio::test]
    async fn a_phone_that_cannot_be_known_is_a_no() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            // no name for a socket, so there is no telling
            fake.phone = std::env::temp_dir().join("x".repeat(200));
            assert_eq!(Phone::at(&fake.phone), Phone::Unknown);
            let (connect, pressed) = (fake.connect(), AtomicUsize::new(0));
            let pasted = paste_through(connect, TEXT, me(), || Ok(()), async |_| press(&fake, &pressed).await).await;
            assert_eq!(pasted, Pasted { went: Went::Not(WhyNot::ConnectUnsafe), back: Back::Untouched });
            assert!((pressed.into_inner(), fake.puts()) == (0, 0) && fake.pasted() == old());
        })
        .await;
    }

    /// By hand, in a virtual machine, with a real compositor and a real window: the socket of the session, the
    /// one of Lume Connect, the number of the program and a command that presses Ctrl+V.
    #[tokio::test]
    #[ignore = "needs a session of its own"]
    async fn into_a_real_window() {
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
        let (socket, pid, keys) = (var("DIVE_AREA_SOCKET"), var("DIVE_AREA_PID").parse().unwrap(), var("DIVE_AREA_KEYS"));
        let phone = PathBuf::from(var("DIVE_AREA_PHONE"));
        let text = std::env::var("DIVE_AREA_TEXT").unwrap_or_else(|_| TEXT.to_string());
        // the user stops it so many milliseconds after the keys started; `DIVE_AREA_HELD`: while it is certain that nothing went out
        let stop = std::env::var("DIVE_AREA_STOP").map_or(60_000, |ms| ms.parse().unwrap());
        let is_held = std::env::var_os("DIVE_AREA_HELD").is_some();
        let connect = move || {
            let end = Line::connect(socket).map_err(|e| e.to_string())?;
            Ok((Connection::from_socket(end).map_err(|e| e.to_string())?, phone))
        };
        let began = tokio::sync::Notify::new();
        let start = Instant::now();
        let paste = paste_through(connect, &text, Program::of(pid).unwrap(), || Ok(()), async |held| {
            if is_held {
                held.waits();
            }
            println!("keys after {:?}", start.elapsed());
            began.notify_one();
            let done = tokio::process::Command::new("sh").args(["-c", &keys]).kill_on_drop(true).status().await;
            println!("keys out after {:?}", start.elapsed());
            if done.is_ok_and(|done| done.success()) { Ok(()) } else { Err("the keys did not go out".into()) }
        });
        tokio::select! {
            pasted = paste => println!("{pasted:?} after {:?}", start.elapsed()),
            () = async {
                began.notified().await;
                tokio::time::sleep(Duration::from_millis(stop)).await;
            } => println!("stopped after {:?}", start.elapsed()),
        }
        // what was given back is there for as long as this runs
        tokio::time::sleep(Duration::from_secs(20)).await;
    }

    /// The window may have read our text before Ctrl+V, for a menu or a history of its own.
    #[tokio::test]
    async fn what_was_read_before_the_keys_does_not_count() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            let connect = fake.connect();
            let still = || {
                if fake.puts() > 0 {
                    assert_eq!(fake.window_reads(), TEXT.as_bytes());
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(())
            };
            let pasted = paste_through(connect, TEXT, me(), still, async |_| { Ok(()) }).await;
            assert_eq!(pasted, Pasted { went: Went::Unsure, back: Back::Restored });
        })
        .await;
    }

    /// The request ends right after Ctrl+V and the window is slow: it gets our text and never the old one.
    #[tokio::test]
    async fn after_the_keys_the_text_stays_for_a_slow_window_whatever_happens() {
        for dropped in [true, false] {
            soon(async {
                let mut fake = Fake::with(Content::App(old()));
                let connect = fake.connect();
                let (out, is_out) = oneshot::channel();
                let task = tokio::spawn(paste_through(connect, TEXT, me(), || Ok(()), async move |_| {
                    let _ = out.send(());
                    // a stop may come while the keys are on their way
                    if dropped { std::future::pending().await } else { Ok(()) }
                }));
                is_out.await.unwrap();
                if dropped {
                    task.abort();
                }
                tokio::time::sleep(hold() / 2).await;
                assert_eq!(fake.window_reads(), TEXT.as_bytes());
                fake.comes_back(&old()).await;
                if !dropped {
                    assert_eq!(task.await.unwrap(), Pasted { went: Went::Read, back: Back::Restored });
                }
            })
            .await;
        }
    }

    #[tokio::test]
    async fn a_stop_before_the_keys_gives_it_back_at_once() {
        // the third time it is asked is right before the keys
        for (stops_at, back) in [(1, Back::Untouched), (2, Back::Untouched), (3, Back::Restored)] {
            soon(async {
                let mut fake = Fake::with(Content::App(old()));
                let (connect, pressed, asked) = (fake.connect(), AtomicUsize::new(0), AtomicUsize::new(0));
                let still = || if asked.fetch_add(1, Ordering::SeqCst) + 1 == stops_at { Err("stopped".to_string()) } else { Ok(()) };
                let start = Instant::now();
                let pasted = paste_through(connect, TEXT, me(), still, async |_| press(&fake, &pressed).await).await;
                assert_eq!(pasted, Pasted { went: Went::Not(WhyNot::Stopped("stopped".into())), back });
                assert!(start.elapsed() < hold(), "nothing to wait for");
                assert_eq!(pressed.into_inner(), 0);
                if back == Back::Restored {
                    fake.comes_back(&old()).await;
                } else {
                    assert!(fake.puts() == 0 && fake.pasted() == old());
                }
            })
            .await;
        }
    }

    #[tokio::test]
    async fn keys_that_did_not_go_out_give_it_back_at_once() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            let (connect, start) = (fake.connect(), Instant::now());
            let pasted = paste_through(connect, TEXT, me(), || Ok(()), async |_| { Err("the brake said no".into()) }).await;
            assert_eq!(pasted, Pasted { went: Went::Not(WhyNot::Failed("the brake said no".into())), back: Back::Restored });
            assert!(start.elapsed() < hold());
            fake.comes_back(&old()).await;
        })
        .await;
    }

    #[tokio::test]
    async fn what_the_user_copies_meanwhile_is_theirs() {
        let theirs = formats(&[("text/plain;charset=utf-8", b"do usuario")]);
        for before in [true, false] {
            soon(async {
                let mut fake = Fake::with(Content::App(old()));
                let (connect, pressed, start) = (fake.connect(), AtomicUsize::new(0), Instant::now());
                let copies = || {
                    fake.copy(Content::App(theirs.clone()));
                    std::thread::sleep(Duration::from_millis(50));
                };
                let still = || {
                    if before && fake.puts() == 1 {
                        copies();
                    }
                    Ok(())
                };
                let pasted = paste_through(connect, TEXT, me(), still, async |_| {
                    pressed.fetch_add(1, Ordering::SeqCst);
                    copies();
                    Ok(())
                })
                .await;
                let went = if before { Went::Not(WhyNot::UserCopied) } else { Went::Unsure };
                assert_eq!(pasted, Pasted { went, back: Back::UserCopied });
                assert_eq!(pressed.into_inner(), usize::from(!before), "their text is never pasted for ours");
                assert!(start.elapsed() < hold(), "nothing to wait for");
                tokio::time::sleep(Duration::from_millis(50)).await;
                assert!(fake.pasted() == theirs && fake.puts() == 1);
            })
            .await;
        }
    }

    /// A password manager empties it after a while, and what it copied must not come back.
    #[tokio::test]
    async fn what_was_emptied_meanwhile_stays_empty() {
        for before in [true, false] {
            soon(async {
                let mut fake = Fake::with(Content::App(old()));
                let (connect, pressed) = (fake.connect(), AtomicUsize::new(0));
                let empties = || {
                    fake.copy(Content::Nothing);
                    std::thread::sleep(Duration::from_millis(50));
                };
                let still = || {
                    if before && fake.puts() == 1 {
                        empties();
                    }
                    Ok(())
                };
                let pasted = paste_through(connect, TEXT, me(), still, async |_| {
                    pressed.fetch_add(1, Ordering::SeqCst);
                    empties();
                    Ok(())
                })
                .await;
                let went = if before { Went::Not(WhyNot::UserCopied) } else { Went::Unsure };
                assert_eq!(pasted, Pasted { went, back: Back::UserCopied });
                assert_eq!(pressed.into_inner(), usize::from(!before));
                tokio::time::sleep(Duration::from_millis(50)).await;
                assert!(fake.pasted().is_empty() && fake.puts() == 1);
            })
            .await;
        }
    }

    /// The key of the portal is worth nothing later; the names of the files are.
    #[tokio::test]
    async fn files_come_back_without_the_key_of_the_portal() {
        soon(async {
            let files = formats(&[("text/uri-list", b"file:///a\r\n")]);
            let all: Vec<_> = formats(&[("application/vnd.portal.filetransfer", b"key")]).into_iter().chain(files.clone()).collect();
            let mut fake = Fake::with(Content::App(all));
            let connect = fake.connect();
            let pasted = paste_through(connect, TEXT, me(), || Ok(()), async |_| press(&fake, &AtomicUsize::new(0)).await).await;
            assert_eq!(pasted, Pasted { went: Went::Read, back: Back::Restored });
            fake.comes_back(&files).await;
        })
        .await;
    }

    /// It came empty all the same: that is not what somebody copied.
    #[tokio::test]
    async fn what_was_given_back_and_comes_empty_is_not_kept() {
        soon(async {
            let mut fake = Fake::with(Content::App(formats(&[("text/plain", b""), (SECRET.0, b"secret"), (BACK, b"")])));
            let (connect, pressed) = (fake.connect(), AtomicUsize::new(0));
            let pasted = paste_through(connect, TEXT, me(), || Ok(()), async |_| press(&fake, &pressed).await).await;
            assert_eq!(pasted, Pasted { went: Went::Not(WhyNot::CannotKeep("what was given back before does not come out whole".into())), back: Back::Untouched });
            assert_eq!((pressed.into_inner(), fake.puts()), (0, 0));
        })
        .await;
    }

    /// The brake holds Ctrl+V for a while. A stop then gives it back at once, and one while it leaves gives the
    /// window all of its time, counted from the stop.
    #[tokio::test]
    async fn a_stop_while_the_keys_are_held_knows_whether_they_are_out() {
        for out in [false, true] {
            soon(async {
                let mut fake = Fake::with(Content::App(old()));
                let connect = fake.connect();
                let (tell, is_held) = oneshot::channel();
                let task = tokio::spawn(paste_through(connect, TEXT, me(), || Ok(()), async move |held: Held| {
                    held.waits();
                    if out {
                        held.goes();
                    }
                    let _ = tell.send(());
                    std::future::pending().await
                }));
                is_held.await.unwrap();
                tokio::time::sleep(hold() * 3 / 4).await;
                task.abort();
                let stopped = Instant::now();
                if out {
                    tokio::time::sleep(hold() / 2).await;
                    assert_eq!(fake.window_reads(), TEXT.as_bytes(), "it may have gone out only now");
                }
                fake.comes_back(&old()).await;
                assert!(out || stopped.elapsed() < hold() / 2, "nothing went out");
            })
            .await;
        }
    }

    /// The time of the window starts when the keys went out, not when they were asked for.
    #[tokio::test]
    async fn the_time_of_the_window_starts_when_the_keys_are_out() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            let connect = fake.connect();
            let (tell, is_out) = oneshot::channel();
            let task = tokio::spawn(paste_through(connect, TEXT, me(), || Ok(()), async move |_| {
                tokio::time::sleep(hold() * 3 / 4).await;
                let _ = tell.send(());
                Ok(())
            }));
            is_out.await.unwrap();
            tokio::time::sleep(hold() / 10).await;
            task.abort();
            tokio::time::sleep(hold() / 2).await;
            assert_eq!(fake.window_reads(), TEXT.as_bytes());
            fake.comes_back(&old()).await;
        })
        .await;
    }

    #[tokio::test]
    async fn a_copy_that_was_asked_for_is_read_covered_and_goes_away() {
        for late in [false, true] {
            soon(async {
                let mut fake = Fake::with(Content::App(old()));
                let connect = fake.connect();
                let mut lent = Borrowed::take_from(connect).await.unwrap();
                let wait = tokio::spawn(lent.expect(|text| text.starts_with("cena"), Duration::from_millis(if late { 1 } else { 2000 })));
                tokio::time::sleep(Duration::from_millis(50)).await;
                fake.copy(Content::App(formats(&[("text/plain;charset=utf-8", b"cena 1")])));
                assert_eq!(wait.await.unwrap(), (!late).then(|| "cena 1".to_string()));
                assert!(lent.is_ours("cena 1", true));
                tokio::time::sleep(Duration::from_millis(50)).await;
                assert_eq!((fake.puts(), fake.window_reads()), (1, Vec::new()), "it does not stay there");
                // and the work goes on
                lent.offer(TEXT, me()).await.unwrap();
                lent.pressing().await.unwrap();
                assert_eq!(fake.window_reads(), TEXT.as_bytes());
                assert!(lent.was_read(hold()).await);
                assert_eq!(lent.give_back().await, Back::Restored);
                fake.comes_back(&old()).await;
            })
            .await;
        }
    }

    /// What `lume-clip-store` reads: a copy is asked for before it comes, each one that came is known by its sum also
    /// when the next was asked for already, and nothing of it is written down.
    #[tokio::test]
    async fn the_history_hears_which_copies_were_asked_for() {
        soon(async {
            let dir = std::env::temp_dir().join(format!("dive-notice-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("lume-dive-copies");
            let told = || std::fs::read_to_string(&file).unwrap_or_default();
            let mut fake = Fake::with(Content::App(old()));
            fake.phone = dir.join("lume-connect.sock");
            let connect = fake.connect();
            let lent = Borrowed::take_from(connect).await.unwrap();
            assert!(!file.exists(), "nobody asked yet");
            for n in 1..=2 {
                let copied = lent.expect(|text| text.starts_with("cena"), Duration::from_secs(2));
                assert!(told().lines().last().unwrap().starts_with("asks "), "before the keys: {}", told());
                // the keys take their time, and the thread hears of it meanwhile
                tokio::time::sleep(Duration::from_millis(30)).await;
                fake.copy(Content::App(formats(&[("text/plain;charset=utf-8", format!("cena {n}").as_bytes())])));
                assert_eq!(copied.await, Some(format!("cena {n}")));
                assert_eq!((told().lines().count(), told().contains("asks")), (n, true), "not proven yet: {}", told());
                lent.is_ours(&format!("cena {n}"), true);
                assert_eq!((told().lines().count(), told().contains("asks")), (n, false), "{}", told());
            }
            let sum = |text: &str| {
                let mut child = std::process::Command::new("sha256sum").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
                child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
                String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()[..64].to_string()
            };
            let all = told();
            let of: Vec<&str> = all.lines().map(|line| line.split(' ').nth(1).unwrap()).collect();
            assert_eq!(of, [sum("cena 1"), sum("cena 2")]);
            assert!(!all.contains("cena"));
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
            // a copy of the user is never told of
            let copied = lent.expect(|text| text.starts_with("cena"), Duration::from_secs(2));
            tokio::time::sleep(Duration::from_millis(30)).await;
            fake.copy(Content::App(formats(&[("text/plain;charset=utf-8", b"do usuario")])));
            assert_eq!(copied.await, None);
            assert!(!told().contains(&sum("do usuario")) && !told().contains("asks"), "{}", told());
            assert_eq!(lent.give_back().await, Back::UserCopied);
            std::fs::remove_dir_all(&dir).unwrap();
        })
        .await;
    }

    /// Nothing tells a scene of the user from the one that was asked for but what is in it, and how many came. `|` is
    /// where the Dive asks, and what comes after it are copies: the one of the Dive (d), and two of the user, of
    /// which one is the same (D) as the one of the Dive.
    #[tokio::test]
    async fn a_scene_of_the_user_stays_on_the_clipboard_and_in_the_history() {
        let (long, short) = (Duration::from_secs(2), Duration::from_millis(1));
        for (n, (what, theirs)) in [
            ("before ours |ud|d", Some("cena da pessoa")),
            ("with ours |du|d", Some("cena da pessoa")),
            ("after ours |d|du", Some("cena da pessoa")),
            ("in place of ours, which is late |u|d|d", Some("cena da pessoa")),
            ("when ours never came -|u|d|d", Some("cena da pessoa")),
            ("the same before ours |Dd|d", Some("cena do Dive")),
            ("the same after ours |d|dD", Some("cena do Dive")),
            ("none |d|d|d", None),
            ("none, and nothing to hold it against |d", None),
        ]
        .into_iter()
        .enumerate()
        {
            soon(async {
                let dir = std::env::temp_dir().join(format!("dive-theirs-{}-{n}", std::process::id()));
                std::fs::create_dir_all(&dir).unwrap();
                let told = || std::fs::read_to_string(dir.join("lume-dive-copies")).unwrap_or_default();
                let mut fake = Fake::with(Content::App(old()));
                fake.phone = dir.join("lume-connect.sock");
                let connect = fake.connect();
                let lent = Borrowed::take_from(connect).await.unwrap();
                let scene = |text: &str| formats(&[("text/plain;charset=utf-8", text.as_bytes()), ("text/html", b"<b>")]);
                let plan = what.rsplit(' ').next().unwrap();
                let (mut asks, mut ours) = (0, 0);
                for (at, round) in plan.split('|').enumerate() {
                    if at == 0 && round.is_empty() {
                        continue;
                    }
                    asks += 1;
                    let copied = lent.expect(|text| text.starts_with("cena"), if at == 0 { short } else { long });
                    for one in round.chars().filter(|one| *one != '-') {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        ours += usize::from(one == 'd');
                        fake.copy(Content::App(scene(if one == 'u' { "cena da pessoa" } else { "cena do Dive" })));
                    }
                    if let Some(text) = copied.await {
                        lent.is_ours(&text, false);
                    }
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
                let back = lent.give_back().await;
                let of = |text: &str| told().matches(&Notice::sum(text.as_bytes())).count();
                assert_eq!(of("cena da pessoa"), 0, "{what}: {}", told());
                assert_eq!(of("cena do Dive"), if ours > 1 { ours } else { 0 }, "{what}: {}", told());
                assert!(!told().contains("asks") && asks >= ours, "{what}: {}", told());
                match theirs {
                    Some(theirs) => {
                        assert_eq!(back, Back::UserCopied, "{what}");
                        assert!(scene(theirs).iter().all(|one| fake.pasted().contains(one)), "{what}: {:?}", fake.pasted());
                    }
                    None => {
                        assert_eq!(back, Back::Restored, "{what}");
                        fake.comes_back(&old()).await;
                    }
                }
                std::fs::remove_dir_all(&dir).unwrap();
            })
            .await;
        }
    }

    /// What the user has when it is over is theirs: no mark, so the history that missed it stores it now.
    async fn is_of_the_user(fake: &Fake, scene: &[(String, Vec<u8>)]) {
        let until = Instant::now() + Duration::from_secs(3);
        while fake.pasted() != scene {
            assert!(Instant::now() < until, "it has {:?}", fake.pasted());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn scene(text: &str) -> Vec<(String, Vec<u8>)> {
        formats(&[("text/plain;charset=utf-8", text.as_bytes()), ("text/html", b"<b>")])
    }

    fn a_scene(text: &str) -> bool {
        text.starts_with("cena")
    }

    /// Cause 1 of what was lost on vm4: covered before anything told whose it was, it was gone before the history read it.
    #[tokio::test]
    async fn a_scene_that_nobody_proved_to_be_ours_is_not_covered() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            let connect = fake.connect();
            let lent = Borrowed::take_from(connect).await.unwrap();
            let copied = lent.expect(a_scene, Duration::from_secs(2));
            fake.copy(Content::App(scene("cena da pessoa")));
            assert_eq!(copied.await.as_deref(), Some("cena da pessoa"));
            assert!(!lent.is_ours("cena da pessoa", false));
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!((fake.puts(), fake.watcher_reads()), (0, b"cena da pessoa".to_vec()), "a history that reads late finds it");
            // ours is covered once it is proven, and not before
            let copied = lent.expect(a_scene, Duration::from_secs(2));
            fake.copy(Content::App(scene("cena do Dive")));
            assert_eq!(copied.await.as_deref(), Some("cena do Dive"));
            assert_eq!(fake.puts(), 0);
            assert!(lent.is_ours("cena do Dive", true));
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!((fake.puts(), fake.watcher_reads()), (1, Vec::new()));
            // Cause 2: it came back with the mark of a password, which a history leaves out.
            assert_eq!(lent.give_back().await, Back::UserCopied);
            is_of_the_user(&fake, &scene("cena da pessoa")).await;
        })
        .await;
    }

    /// Cause 3: a copy of the user while the one before it is read. Nothing goes over it.
    #[tokio::test]
    async fn a_copy_in_the_middle_of_ours_stays() {
        soon(async {
            for theirs in [scene("cena da pessoa"), formats(&[("text/plain", b"do usuario")])] {
                let mut fake = Fake::with(Content::App(old()));
                let connect = fake.connect();
                let lent = Borrowed::take_from(connect).await.unwrap();
                let copied = lent.expect(a_scene, Duration::from_secs(2));
                fake.copy(Content::Then(formats(&[("text/plain;charset=utf-8", b"cena do Dive")]), theirs.clone()));
                assert_eq!(copied.await.as_deref(), Some("cena do Dive"));
                assert!(lent.is_ours("cena do Dive", true));
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert_eq!(fake.puts(), 0, "what is there is not ours any more");
                assert_eq!(lent.give_back().await, Back::UserCopied);
                is_of_the_user(&fake, &theirs).await;
            }
        })
        .await;
    }

    /// Cause 4: the answer to a key that went out before comes when all was given back, or when the user copied and
    /// that ended the loan.
    #[tokio::test]
    async fn an_answer_that_comes_late_does_not_stay_over_what_the_user_copied() {
        soon(async {
            for theirs in [scene("cena da pessoa"), formats(&[("text/plain", b"do usuario")])] {
                let mut fake = Fake::with(Content::App(old()));
                let connect = fake.connect();
                let lent = Borrowed::take_from(connect).await.unwrap();
                let first = lent.expect(a_scene, Duration::from_secs(2));
                fake.copy(Content::App(scene("cena do Dive")));
                assert_eq!(first.await.as_deref(), Some("cena do Dive"));
                assert!(lent.is_ours("cena do Dive", true));
                let second = lent.expect(a_scene, Duration::from_millis(100));
                fake.copy(Content::App(theirs.clone()));
                let _ = second.await;
                assert_eq!(lent.give_back().await, Back::UserCopied);
                is_of_the_user(&fake, &theirs).await;
                fake.copy(Content::App(scene("cena do Dive")));
                is_of_the_user(&fake, &theirs).await;
                // one was owed. The next is of somebody else, and nothing goes over it
                let puts = fake.puts();
                fake.copy(Content::App(scene("cena do Dive")));
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert_eq!(fake.puts(), puts);
            }
        })
        .await;
    }

    /// A password that the user copies while an answer is due is not read, so nothing of it is kept or said.
    #[tokio::test]
    async fn a_password_copied_meanwhile_is_never_asked_for() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            let connect = fake.connect();
            let lent = Borrowed::take_from(connect).await.unwrap();
            let copied = lent.expect(a_scene, Duration::from_millis(200));
            fake.copy(Content::Mute(vec!["text/plain".into(), SECRET.0.into()]));
            assert_eq!(copied.await, None);
            let start = Instant::now();
            assert_eq!(lent.give_back().await, Back::UserCopied);
            assert!(start.elapsed() < Duration::from_millis(500), "it waited for an answer that never comes");
            assert_eq!(fake.puts(), 0);
        })
        .await;
    }

    #[tokio::test]
    async fn a_copy_that_was_not_asked_for_is_of_the_user() {
        soon(async {
            let mut fake = Fake::with(Content::App(old()));
            let connect = fake.connect();
            let mut lent = Borrowed::take_from(connect).await.unwrap();
            let copied = lent.expect(|text| text.starts_with("cena"), Duration::from_secs(2));
            let theirs = formats(&[("text/plain;charset=utf-8", b"do usuario")]);
            tokio::time::sleep(Duration::from_millis(30)).await;
            fake.copy(Content::App(theirs.clone()));
            assert_eq!(copied.await, None);
            assert_eq!(lent.offer(TEXT, me()).await, Err(WhyNot::UserCopied));
            assert_eq!(lent.give_back().await, Back::UserCopied);
            assert!(fake.pasted() == theirs && fake.puts() == 0);
        })
        .await;
    }

    #[tokio::test]
    async fn without_a_compositor_of_its_own_a_test_touches_nothing() {
        // whatever WAYLAND_DISPLAY says
        let failed = |why: &str| Pasted { went: Went::Not(WhyNot::Failed(why.into())), back: Back::Untouched };
        assert_eq!(paste_once(TEXT, me().pid, || Ok(()), async |_| { Ok(()) }).await, failed("no clipboard in tests"));
        let (end, other) = Line::pair().unwrap();
        drop(other);
        let pasted = paste_through(move || Connection::from_socket(end).map(|conn| (conn, PathBuf::new())).map_err(|e| e.to_string()), TEXT, me(), || Ok(()), async |_| { Ok(()) }).await;
        assert!(matches!(pasted, Pasted { went: Went::Not(WhyNot::Failed(_)), back: Back::Untouched }));
    }
}
