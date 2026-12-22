// SPDX-License-Identifier: GPL-3.0-or-later
//! What waits for the user's word before Dive does it: one short line on the HUD, with yes and no.
//!
//! The way of an answer: the HUD that shows the question sends its number over its own connection, `peer.rs`
//! takes that process for the HUD and not for something a model started, and [`Desk::answer`] takes it only
//! from the process that shows the question. A yes is good for one action, on the window, page and element it
//! was given for: everything is looked at again after it, from the start, and what changed meanwhile is asked
//! again or dropped. Everything else is a no: Stop, Esc twice, the lock, a new prompt, a hidden or closed HUD,
//! and no answer.
//!
//! Dive cannot answer itself. While a question is open `brake.rs` lets nothing of it out, no click, no key and
//! nothing asked through accessibility, and lume-comp takes none of its input to a layer like the HUD. The
//! voice does not answer: what a speaker says can come back as the user's.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use lume_dive_core::protocol::DaemonEvent;
use lume_dive_core::question::{Does, NAME_MAX, Question, TEXT_MAX, TITLE_MAX, pt, quoted};
use lume_dive_core::safety::is_window_blocked;
use futures_util::future::join_all;
use lume_wm::{WmAction, WmState, WmWindow};
use serde_json::json;
use tokio::sync::{Mutex, broadcast, oneshot};

use crate::brake::{Action, Brake};
use crate::daemon::{SharedState, as_task, arm_kill_switch, hands_off, refresh_windows, task_gen};
use crate::actions::{NOTHING_TO_SHOW, is_browser};
use crate::risk::{self, Kind};
use crate::scene::{Element, ObjRef, Scene, SceneClient};
use crate::trace;

const TTL: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });
/// A click that was already on its way when the question came up is no answer. The HUD waits longer.
const TOO_SOON: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 500 });
/// Looks, [`CHECK_EVERY`] apart, for the window to be in front.
const WINDOW_COMES_BACK: usize = 6;
const CHECK_EVERY: Duration = Duration::from_millis(50);
/// Time for the question to leave the screen before the action.
const QUESTION_LEAVES: Duration = Duration::from_millis(120);
/// A no holds until the end of the request. What acts without one (another program on MCP) is asked
/// again after this.
const NO_LASTS: Duration = Duration::from_secs(300);

/// Input of any task while the user is being asked.
pub const ASKING: &str = "refused: Dive is waiting for the user's answer on the HUD";
pub const SAID_NO: &str = "refused: the user said no. It was not done; do not try it another way";
pub const NOT_ASKED: &str = "refused: this needs the user's yes on the HUD, and nobody asked for it. It was not done";
pub const NO_ANSWER: &str = "refused: the user did not answer in time. It was not done; do not try it another way. Tell them: \
     \"Não fiz: faltou a sua resposta.\"";
/// Begins like the refusals of what nobody is asked about: without a HUD this is one of them.
pub const NO_HUD: &str = "refused: this is for the user to press, or to allow on the HUD, and the HUD is not on the screen. It was \
     not done; do not try it another way: tell the user to open Lume Dive or to do it";
pub const ENOUGH: &str = "refused: the user was already asked twice in this request. It was not done and they are not asked again; do not \
     try it another way: stop here and tell them what is left for them to do";
pub const TOO_LONG: &str = "refused: the name of the target is too long to show to the user whole. It was not done; do not try it another way";
pub const PAGE_SILENT: &str = "refused: the page did not answer which site it is, so the user could not be asked. It was not done; look at the screen again";
pub const TAKEN_BACK: &str = "refused: stopped by the user before the answer";
pub const CHANGED: &str = "refused: the screen changed after the user's click, so it was not done";

pub const WINDOW_GONE: &str = "refused: that window is gone";

/// Questions in one request. Who gets one after another stops reading them, so the third stays with the user.
const MOST_QUESTIONS: usize = 2;

/// What a yes is good for. All of it must be the same when the action goes out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub kind: Kind,
    pub window: String,
    pub app_id: String,
    pub title: String,
    /// The title stays out of the question.
    pub private: bool,
    pub page: Page,
    pub keys: Option<String>,
    /// What stands around the target. A list that scrolls may give the same button to another row.
    pub near: Vec<String>,
    /// Of `near`, what tells why this is asked. In a dialog all that it says.
    pub about: String,
    pub dialog: bool,
    /// What is written on the target, when that is not its name.
    pub inside: String,
    /// Another one on the screen has the same name.
    pub alike: bool,
    pub object: Option<ObjRef>,
    pub role: String,
    pub name: String,
    pub text: Text,
    /// Typing in this window until the request ends, and not one act.
    pub blind: bool,
}

impl Subject {
    /// Whether this is the thing `asked` was about, whatever else about it changed.
    fn is_still(&self, asked: &Self) -> bool {
        self.kind == asked.kind
            && self.window == asked.window
            && self.object == asked.object
            && self.page == asked.page
            && self.keys == asked.keys
    }
}

/// Where an action would happen, as it was just read.
pub struct Setting<'a> {
    pub kind: Kind,
    pub window: &'a WmWindow,
    pub scene: &'a Scene,
    /// What is under the pointer or has the keyboard.
    pub element: Option<&'a Element>,
    /// It is part of a page, also of one that the scene does not list.
    pub in_page: bool,
    pub keys: Option<&'a [String]>,
    /// The text around the element, or of the dialog it is in.
    pub near: Vec<String>,
    pub dialog: bool,
    /// The text on the element.
    pub inside: Vec<String>,
    /// Another one on the screen has the same name.
    pub alike: bool,
}

impl<'a> Setting<'a> {
    /// Something that nobody describes.
    pub fn new(kind: Kind, window: &'a WmWindow, scene: &'a Scene) -> Self {
        Self { kind, window, scene, element: None, in_page: false, keys: None, near: Vec::new(), dialog: false, inside: Vec::new(), alike: false }
    }

    /// Of the text around, what tells why this is asked.
    fn about(&self) -> String {
        let button = |text: &&String| self.scene.elements.iter().any(|e| e.role == "button" && e.name == **text);
        // The other buttons of a dialog are no part of what it says, unless it says nothing else.
        let said: Vec<String> = self.near.iter().filter(|text| !button(text)).cloned().collect();
        risk::telling(if said.is_empty() { &self.near } else { &said }, !self.dialog)
    }

    fn inside(&self) -> String {
        let written = risk::telling(&self.inside, false);
        let called = self.element.is_some_and(|e| risk::same_words(&e.name, &written));
        if called { String::new() } else { written }
    }
}

/// What the user is asked about. Nobody is asked while the page does not answer where it is.
pub async fn subject(client: &SceneClient, at: Setting<'_>) -> Result<Subject, String> {
    let page = match at.element {
        Some(element) if element.page.is_some() || at.in_page => {
            client.addresses(element).await.map_err(|_| PAGE_SILENT)?.map_or(Page::Unknown, |found| Page::from_addresses(&found))
        }
        // The tab in front, for a key that closes it.
        None if is_browser(&at.window.app_id) => match at.scene.elements.iter().find(|e| e.page.is_some()) {
            Some(any) if at.keys.is_some() => {
                let found = client.addresses(any).await.map_err(|_| PAGE_SILENT)?.unwrap_or_default();
                Page::from_addresses(found.last().map_or(&[], std::slice::from_ref))
            }
            _ => Page::Unknown,
        },
        _ => Page::None,
    };
    let text = match (at.kind, at.element) {
        (Kind::Send, Some(field)) if field.is_editable() => text_of(client, field).await,
        (Kind::Send, Some(_)) => text_of_form(client, at.scene).await,
        _ => Text::None,
    };
    Ok(Subject {
        kind: at.kind,
        window: at.window.id.clone(),
        app_id: at.window.app_id.clone(),
        title: at.window.title.clone(),
        // A window on the blocklist gets no input, so it does not come this far.
        private: false,
        page,
        object: at.element.map(|e| e.obj.clone()),
        role: at.element.map(|e| e.role.to_string()).unwrap_or_default(),
        name: match (at.element, at.kind) {
            (Some(element), _) => element.name.clone(),
            (None, Kind::Close) => "o que está na frente nessa janela".into(),
            _ => String::new(),
        },
        keys: at.keys.map(|keys| keys.join("+")),
        about: at.about(),
        dialog: at.dialog,
        inside: at.inside(),
        near: at.near,
        alike: at.alike,
        text,
        blind: false,
    })
}

/// `field` is no password: those are refused before anything is asked.
async fn text_of(client: &SceneClient, field: &Element) -> Text {
    client.read_text(field).await.map_or(Text::Unread, Text::Words)
}

/// What stands in the fields that a "Send" button may send: nobody says which ones it takes.
async fn text_of_form(client: &SceneClient, scene: &Scene) -> Text {
    const MOST: usize = 12;
    // The address bar is a field of the browser, not of the page.
    let paged = scene.elements.iter().any(|e| e.page.is_some());
    let fields: Vec<&Element> = scene
        .elements
        .iter()
        .filter(|e| e.is_editable() && !e.is_password() && !e.offscreen && (e.page.is_some() || !paged))
        .take(MOST + 1)
        .collect();
    let read = join_all(fields.iter().take(MOST).map(|field| client.read_text(field))).await;
    let mut parts: Vec<String> = Vec::new();
    let mut unread = fields.len() > MOST;
    for (field, text) in fields.iter().zip(read) {
        match text {
            Some(text) if text.trim().is_empty() => {}
            Some(text) => parts.push(format!("{}: {}", quoted(&field.name, TITLE_MAX), text.trim())),
            None => unread = true,
        }
    }
    match (parts.is_empty(), unread) {
        (true, true) => Text::Unread,
        (true, false) => Text::None,
        // Part of it is not all of it, and the question may not pass it off as that.
        (false, true) => Text::Words(format!("(há campos que o Dive não leu) {}", parts.join(" · "))),
        (false, false) => Text::Words(parts.join(" · ")),
    }
}

/// The page an action happens in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Page {
    /// Not in a web page.
    None,
    /// In a page that does not tell its address.
    Unknown,
    At { hosts: Vec<String>, address: u64 },
}

impl Page {
    /// From the addresses of the documents around an element, the innermost first.
    pub fn from_addresses(addresses: &[String]) -> Self {
        let hosts: Option<Vec<String>> = addresses.iter().map(|address| site_of(address)).collect();
        let Some(hosts) = hosts.filter(|h| !h.is_empty()) else { return Self::Unknown };
        let (inner, outer) = (hosts[0].clone(), hosts[hosts.len() - 1].clone());
        // A frame of another site inside the one the user sees.
        let hosts = if inner == outer { vec![outer] } else { vec![inner, outer] };
        Self::At { hosts, address: fingerprint(&addresses.join("\n")) }
    }
}

/// The host of a web address, in ASCII: letters of another alphabet that look the same show.
fn site_of(address: &str) -> Option<String> {
    let url = reqwest::Url::parse(address.trim()).ok()?;
    match url.scheme() {
        "http" | "https" => url.host_str().map(str::to_string),
        "file" => Some("arquivo deste computador".into()),
        _ => None,
    }
}

/// The text a send would send. It goes to the HUD and nowhere else, so it has no `Debug` of its own.
#[derive(Clone, PartialEq, Eq, Default)]
pub enum Text {
    /// Nothing is sent.
    #[default]
    None,
    Unread,
    Words(String),
}

impl std::fmt::Debug for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::None => "None",
            Self::Unread => "Unread",
            Self::Words(_) => "Words(..)",
        })
    }
}

impl Text {
    fn shown(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Unread => Some(String::new()),
            Self::Words(words) => Some(quoted(words, TEXT_MAX)),
        }
    }
}

fn fingerprint(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

struct Open {
    id: u64,
    since: Instant,
    /// Gone once an answer was taken.
    answer: Option<oneshot::Sender<Said>>,
}

/// An answer, and the window that was in front when it came.
struct Said {
    go: bool,
    front: Option<String>,
}

#[derive(Default)]
struct Inner {
    last_id: u64,
    open: Option<Open>,
    /// Processes of the HUD that listen now.
    huds: Vec<i32>,
    /// The task that got no yes, when, and why.
    denied: Option<(u64, Instant, &'static str)>,
    /// The task that was asked last, when, and how many questions it had.
    shown: Option<(u64, Instant, usize)>,
    /// Where the user let the request type without Dive seeing where the cursor is.
    typing: Option<Typing>,
    /// The last window that was in front. Nobody is while the HUD has the keyboard.
    front: Option<String>,
}

/// The one yes that is good for more than one act. It is for text and keys that move around: what sends,
/// erases, closes or is a password goes by its own rule, whoever has this.
struct Typing {
    task: u64,
    since: Instant,
    window: String,
    title: String,
    page: Page,
}

/// The question that is open, if any, and who may answer it.
#[derive(Clone, Default)]
pub struct Desk(Arc<StdMutex<Inner>>);

/// A HUD that listens, until this is dropped.
pub struct Seat(Desk, i32);

impl Drop for Seat {
    fn drop(&mut self) {
        let mut inner = self.0.inner();
        if let Some(i) = inner.huds.iter().position(|pid| *pid == self.1) {
            inner.huds.swap_remove(i);
        }
    }
}

/// The question ends with this, also when its task is dropped.
struct Asked {
    desk: Desk,
    id: u64,
    events: broadcast::Sender<DaemonEvent>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        // A stop closed it already, and there may be another one by now.
        if self.desk.close(Some(self.id)).is_some() {
            let _ = self.events.send(DaemonEvent::AskedNoMore { id: self.id });
        }
    }
}

impl Desk {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_open(&self) -> bool {
        self.inner().open.is_some()
    }

    /// Takes away the question that is open, or only the one with this number.
    fn close(&self, only: Option<u64>) -> Option<u64> {
        self.inner().open.take_if(|open| only.is_none_or(|id| id == open.id)).map(|open| open.id)
    }

    /// The request ends here. Its question goes now and not when its task wakes up: the next request must not
    /// find it in the way.
    pub fn stop(&self, events: &broadcast::Sender<DaemonEvent>) {
        self.no_more_typing();
        if let Some(id) = self.close(None) {
            let _ = events.send(DaemonEvent::AskedNoMore { id });
        }
    }

    /// What the compositor shows now.
    pub fn sees(&self, wm: &WmState) {
        let mut inner = self.inner();
        if let Some(front) = &wm.focused_window {
            inner.front = Some(front.clone());
        }
        let holds = |given: &Typing| {
            let there = wm.windows.iter().any(|w| w.id == given.window && same_title(&w.title, &given.title, false));
            there && wm.focused_window.as_ref().is_none_or(|front| *front == given.window)
        };
        if inner.typing.as_ref().is_some_and(|given| !holds(given)) {
            inner.typing = None;
        }
    }

    pub fn seat(&self, pid: i32) -> Seat {
        self.inner().huds.push(pid);
        Seat(self.clone(), pid)
    }

    /// Why the request of `task` gets no other question. The same act shown `again` is no other one.
    fn denied(&self, task: u64, in_turn: bool, again: bool) -> Option<&'static str> {
        let holds = |of: u64, at: Instant| of == task && (in_turn || at.elapsed() < NO_LASTS);
        let inner = self.inner();
        let denied = inner.denied.filter(|(of, at, _)| holds(*of, *at)).map(|(.., why)| why);
        denied.or_else(|| inner.shown.filter(|(of, at, asked)| !again && holds(*of, *at) && *asked >= MOST_QUESTIONS).map(|_| ENOUGH))
    }

    /// Whether the user let `task` type blindly in this very window. It ends for good with the request, with a
    /// stop, and when another window or page comes: one that comes back is asked about again.
    pub fn may_type(&self, task: u64, in_turn: bool, window: &WmWindow, page: &Page) -> bool {
        let mut inner = self.inner();
        let holds = inner.typing.as_ref().is_some_and(|given| {
            given.task == task
                && (in_turn || given.since.elapsed() < NO_LASTS)
                && given.window == window.id
                && same_title(&given.title, &window.title, false)
                && given.page == *page
        });
        if !holds {
            inner.typing = None;
        }
        holds
    }

    /// Only once the first of it went out: what changed after the click let nothing in.
    fn lets_type(&self, task: u64, asked: &Subject) {
        self.inner().typing = Some(Typing {
            task,
            since: Instant::now(),
            window: asked.window.clone(),
            title: asked.title.clone(),
            page: asked.page.clone(),
        });
    }

    /// Something there may be a terminal.
    pub fn no_more_typing(&self) {
        self.inner().typing = None;
    }

    fn has_hud(&self) -> bool {
        !self.inner().huds.is_empty()
    }

    /// The answer of process `pid`, which `peer.rs` already took for the HUD. It must also be the one that
    /// shows the question: the same program started by someone else is not.
    pub fn answer(&self, pid: Option<i32>, id: u64, go: bool) -> Result<(), &'static str> {
        let mut inner = self.inner();
        if !pid.is_some_and(|pid| inner.huds.contains(&pid)) {
            return Err(crate::peer::ONLY_THE_USER);
        }
        let front = inner.front.clone();
        let open = inner.open.as_mut().filter(|open| open.id == id).ok_or("that question is over")?;
        if go && open.since.elapsed() < TOO_SOON {
            return Err("too soon: the question had just come up");
        }
        let answer = open.answer.take().ok_or("that question was answered")?;
        answer.send(Said { go, front }).map_err(|_| "that question is over")
    }
}

/// Whether a refusal ends the request there: nobody tries again, nor another way.
pub fn is_final(why: &str) -> bool {
    [SAID_NO, NO_ANSWER, NO_HUD, ENOUGH, TAKEN_BACK, TOO_LONG, NOT_ASKED].contains(&why)
}

/// The words for the user when what they asked for did not happen because of a question.
pub fn for_the_user(why: &str) -> Option<&'static str> {
    Some(match why {
        NO_ANSWER => pt::NO_ANSWER,
        SAID_NO => pt::SAID_NO,
        NOT_ASKED => pt::NOT_ASKED,
        NO_HUD => pt::NO_HUD,
        ENOUGH => pt::ENOUGH,
        TOO_LONG => pt::TOO_LONG,
        PAGE_SILENT => pt::PAGE_SILENT,
        TAKEN_BACK => pt::TAKEN_BACK,
        CHANGED => pt::CHANGED,
        WINDOW_GONE => pt::WINDOW_GONE,
        ASKING => pt::ASKING,
        NOTHING_TO_SHOW => pt::NOTHING_TO_SHOW,
        _ => return None,
    })
}

/// Whether a window is where it was by its title: the count of what is new in front of it says nothing, nor
/// does the mark of what is not saved. That one counts when the window would close.
fn same_title(a: &str, b: &str, closes: bool) -> bool {
    let bare = |title: &str| -> String {
        let marks: &[char] = if closes { &[] } else { &['*', '●', '•'] };
        let mut rest = title.trim();
        loop {
            let counted = rest.strip_prefix('(').and_then(|rest| rest.split_once(')'));
            let next = match counted {
                Some((count, next)) if count.trim_end_matches('+').parse::<u32>().is_ok() => next,
                _ => rest.trim_start_matches(marks).trim_end_matches(marks),
            };
            let next = next.trim();
            if next == rest || next.is_empty() {
                return rest.to_string();
            }
            rest = next;
        }
    };
    bare(a) == bare(b)
}

/// The user's yes, to one thing as it was asked. Only [`ask`] makes one, and `brake.rs` takes it.
#[derive(Debug)]
pub struct Yes(Subject);

impl Yes {
    pub fn covers(&self, now: &Subject) -> bool {
        // Whether another one has the same name only decides what is shown.
        same_title(&self.0.title, &now.title, now.kind == Kind::Close)
            && Subject { alike: now.alike, title: now.title.clone(), ..self.0.clone() } == *now
    }

    pub fn window(&self) -> &str {
        &self.0.window
    }
}

/// How far one try to do something came.
pub enum Try<T> {
    Done(T),
    /// The user has to be asked about this first. Nothing was done.
    Asks(Subject),
}

/// Whether what `asks` for a yes has it. A yes for something that needs none was for another thing.
pub fn allows(asks: Option<&Subject>, yes: Option<&Yes>) -> Result<(), String> {
    match (asks, yes) {
        (None, None) => Ok(()),
        (Some(now), Some(yes)) if yes.covers(now) => Ok(()),
        (_, Some(_)) => Err(CHANGED.into()),
        (Some(_), None) => Err(NOT_ASKED.into()),
    }
}

/// Tries, asks the user when the try says so, and tries again from the start: nothing that was read
/// before their click counts after it.
pub async fn until_done<T, F>(
    shared: &Arc<Mutex<SharedState>>,
    attempt: impl Fn(Option<Yes>) -> F,
) -> Result<T, String>
where
    F: Future<Output = Result<Try<T>, String>>,
{
    // A stop while the user is waited for ends it, also when this is no part of a request.
    // On the heap: an action is deep inside a request already, and this holds one more try of it.
    as_task(shared, Box::pin(async {
        let mut asked: Option<Subject> = None;
        let mut questions = 0;
        let mut yes: Option<Yes> = None;
        loop {
            let mut now = match Box::pin(attempt(yes.take())).await? {
                Try::Done(done) => {
                    if let Some(asked) = asked.filter(|asked| asked.blind) {
                        let task = task_gen(shared).await;
                        let st = shared.lock().await;
                        if st.may_act(task) {
                            st.confirm.lets_type(task, &asked);
                        }
                    }
                    return Ok(done);
                }
                Try::Asks(now) => now,
            };
            if let Some(was) = &asked {
                trace::emit("confirm.changed", json!({}));
                // The same thing with something new about it is shown once more. If it is another thing now, a
                // list that moved brings the next row here, and a question that looks the same would get a yes for
                // the wrong one.
                if !now.is_still(was) || questions == 2 {
                    return Err(CHANGED.into());
                }
                // What stands around it may be all that changed, and the same words again would not tell.
                now.alike = true;
            }
            let (said, front) = ask(shared, &now, asked.is_some()).await?;
            yes = Some(said);
            questions += 1;
            tokio::time::sleep(QUESTION_LEAVES).await;
            // A window that closes needs no front, and one behind stays behind.
            if now.role != "window" {
                bring_back(shared, &now, front).await?;
            }
            asked = Some(now);
        }
    }))
    .await
}

/// What a window action has to be asked about: closing takes along what was not saved. `by_user` is for
/// "fecha a janela", said just like that: no model chose it, and it is asked only where closing ends
/// what runs inside (terminals and the other apps Dive keeps its hands off).
pub fn closing(st: &SharedState, action: &WmAction, by_user: bool) -> Result<Option<Subject>, String> {
    let WmAction::CloseWindow { id } = action else { return Ok(None) };
    let window = st.wm_state.windows.iter().find(|w| w.id == *id).ok_or(WINDOW_GONE)?;
    let private = is_window_blocked(&window.app_id, &window.title, &st.config);
    if by_user && !private && hands_off(window).is_none() {
        return Ok(None);
    }
    Ok(Some(Subject {
        kind: Kind::Close,
        window: window.id.clone(),
        app_id: window.app_id.clone(),
        title: window.title.clone(),
        private,
        page: Page::None,
        object: None,
        role: "window".into(),
        name: "a janela toda".into(),
        keys: None,
        near: Vec::new(),
        about: String::new(),
        dialog: false,
        inside: String::new(),
        alike: false,
        text: Text::None,
        blind: false,
    }))
}

/// What the compositor says is in front now.
async fn in_front(shared: &Arc<Mutex<SharedState>>) -> Option<String> {
    refresh_windows(shared).await;
    shared.lock().await.wm_state.focused_window.clone()
}

/// The answer may have taken the keyboard to the HUD, or the user somewhere else before it: `front` is what was
/// in front when they gave it. From there the window it was about comes back, and the next try looks at
/// everything again. A window that comes to the front after the answer ends it: the user moved on, or a program
/// took the focus, and neither was asked about.
async fn bring_back(shared: &Arc<Mutex<SharedState>>, asked: &Subject, front: Option<String>) -> Result<(), String> {
    // The HUD lets go of the keyboard with the answer, and then the window comes back by itself.
    let there = async || {
        let now = in_front(shared).await;
        // A stop ends the wait too.
        Brake::admit(shared, &Action::Lease).await?;
        if !shared.lock().await.wm_state.windows.iter().any(|w| w.id == asked.window) {
            return Err(WINDOW_GONE.to_string());
        }
        match now {
            Some(id) if id == asked.window => Ok(Some(true)),
            Some(id) if Some(&id) != front.as_ref() => Err(CHANGED.to_string()),
            Some(_) => Ok(Some(false)),
            None => Ok(None),
        }
    };
    for _ in 0..WINDOW_COMES_BACK {
        match there().await? {
            Some(true) => return Ok(()),
            Some(false) => break,
            None => {}
        }
        tokio::time::sleep(CHECK_EVERY).await;
    }
    let focus = WmAction::FocusWindow { id: asked.window.clone() };
    let comp = shared.lock().await.comp.clone();
    let done = Brake::admit(shared, &Action::Window(&focus, None)).await?.brake.window(&comp, focus.clone()).await;
    trace::emit("confirm.window_back", json!({ "error": done.err() }));
    for _ in 0..WINDOW_COMES_BACK {
        if there().await? == Some(true) {
            return Ok(());
        }
        tokio::time::sleep(CHECK_EVERY).await;
    }
    Err(CHANGED.into())
}

/// Asks and waits. `Ok` only after the user's yes, with the window that was in front then. `again` is for the
/// same act with something new about it.
async fn ask(shared: &Arc<Mutex<SharedState>>, subject: &Subject, again: bool) -> Result<(Yes, Option<String>), String> {
    let epoch = task_gen(shared).await;
    // Esc twice and the lock screen are only seen under a lease.
    arm_kill_switch(shared).await;
    // Who is in front is known before the HUD can take the keyboard.
    refresh_windows(shared).await;
    let (asked, mut answer) = open(shared, epoch, subject, again).await?;
    let started = Instant::now();
    let outcome = loop {
        tokio::select! {
            biased;
            said = &mut answer => break match said {
                Ok(Said { go: true, front }) => Ok(front),
                Ok(_) => Err(SAID_NO),
                Err(_) => Err(TAKEN_BACK),
            },
            () = tokio::time::sleep(CHECK_EVERY) => {}
        }
        // For `Desk::sees`, which keeps the last window that was in front.
        refresh_windows(shared).await;
        if let Err(why) = may_ask(&*shared.lock().await, epoch) {
            break Err(why);
        }
        if started.elapsed() >= TTL {
            break Err(NO_ANSWER);
        }
    };
    // The click and a stop can come together: the stop wins.
    let outcome = may_ask(&*shared.lock().await, epoch).and(outcome);
    if let Err(why) = outcome {
        let mut inner = asked.desk.inner();
        // The next request may have been told no by now.
        if inner.denied.is_none_or(|(of, ..)| of <= epoch) {
            inner.denied = Some((epoch, Instant::now(), why));
        }
    }
    trace::user_waited(started.elapsed());
    // `user.waited` is the one to take off the time of a turn, see `user_wait_ms` in its summary.
    trace::emit("user.waited", json!({ "ms": started.elapsed().as_millis() as u64, "refused": outcome.as_ref().err() }));
    outcome.map(|front| (Yes(subject.clone()), front)).map_err(String::from)
}

/// Whether a question may stand: the task runs, the lease watches for Esc twice, the HUD is there.
fn may_ask(st: &SharedState, epoch: u64) -> Result<(), &'static str> {
    if !st.may_act(epoch) || !st.config.enabled {
        return Err(TAKEN_BACK);
    }
    if !st.hud_visible || !st.confirm.has_hud() {
        return Err(NO_HUD);
    }
    if st.lease.is_none() { Err(TAKEN_BACK) } else { Ok(()) }
}

/// Whether a question could be asked now. `Err` is what it would come to.
pub async fn can_ask(shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
    let task = task_gen(shared).await;
    arm_kill_switch(shared).await;
    let st = shared.lock().await;
    may_ask(&st, task)?;
    st.confirm.denied(task, st.active_cancel.is_some(), false).map_or(Ok(()), |why| Err(why.into()))
}

async fn open(
    shared: &Arc<Mutex<SharedState>>,
    epoch: u64,
    subject: &Subject,
    again: bool,
) -> Result<(Asked, oneshot::Receiver<Said>), String> {
    // Input that is on its way arrives first: none may come with the question up.
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    let mut st = shared.lock().await;
    may_ask(&st, epoch)?;
    // Nothing is cut off a question in silence, and what stands at the end may be what matters.
    if quoted(&subject.name, usize::MAX).chars().count() > NAME_MAX {
        return Err(TOO_LONG.into());
    }
    let in_turn = st.active_cancel.is_some();
    let desk = st.confirm.clone();
    if let Some(why) = desk.denied(epoch, in_turn, again) {
        return Err(why.into());
    }
    let (answer, said) = oneshot::channel();
    let id = {
        let mut inner = desk.inner();
        if inner.open.is_some() {
            return Err(ASKING.into());
        }
        inner.last_id += 1;
        inner.open = Some(Open { id: inner.last_id, since: Instant::now(), answer: Some(answer) });
        let before = inner.shown.filter(|(of, at, _)| *of == epoch && (in_turn || at.elapsed() < NO_LASTS)).map_or(0, |(.., asked)| asked);
        inner.shown = Some((epoch, Instant::now(), before + usize::from(!again)));
        inner.last_id
    };
    let events = st.events_tx.clone();
    let asked = Asked { desk, id, events: events.clone() };
    st.clear_overlays();
    trace::emit("confirm.asked", json!({ "id": id, "kind": format!("{:?}", subject.kind), "role": subject.role }));
    let _ = events.send(DaemonEvent::Asked { question: question(id, subject) });
    Ok((asked, said))
}

fn question(id: u64, subject: &Subject) -> Question {
    // A button that closes is a click like any other, and has a name of its own.
    let closes = subject.kind == Kind::Close && (subject.keys.is_some() || subject.role == "window");
    let window = subject.blind || closes;
    Question {
        id,
        does: match subject.kind {
            _ if subject.blind => Does::TypeBlind,
            _ if closes => Does::Close,
            Kind::Send => Does::Send,
            _ => Does::Press,
        },
        what: match window {
            true if subject.private => String::new(),
            true => quoted(&subject.title, TITLE_MAX),
            false => quoted(&subject.name, NAME_MAX),
        },
        inside: quoted(&subject.inside, TEXT_MAX),
        near: match quoted(&subject.near.join(" "), TITLE_MAX) {
            near if subject.alike && !subject.dialog => quoted(&format!("{} {near}", subject.about), TEXT_MAX),
            _ => quoted(&subject.about, TEXT_MAX),
        },
        dialog: subject.dialog,
        keys: subject.keys.clone(),
        text: subject.text.shown(),
        in_page: subject.page != Page::None,
        site: match &subject.page {
            Page::At { hosts, .. } => hosts.clone(),
            Page::None | Page::Unknown => Vec::new(),
        },
        ttl_ms: TTL.as_millis() as u64,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::daemon::tests::{acting, fake_comp, inputs};
    use crate::brake::Touch;
    use crate::daemon::{dispatch_ops, window_action as daemon_window_action};
    use lume_dive_core::overlay::{OverlayColor, OverlayItem};
    use lume_wm::{DiveAbortReason, DiveInputOp, DiveMode};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The process of the HUD in a test.
    const HUD: i32 = 4242;

    /// A HUD with a user at it. What comes out is what they see and where they answer, over the same way as
    /// the real one after its socket.
    pub(crate) struct Cards {
        events: broadcast::Receiver<DaemonEvent>,
        desk: Desk,
        seat: Option<Seat>,
    }

    pub(crate) struct Answer(Desk, u64);

    impl Answer {
        pub(crate) fn send(self, go: bool) -> Result<(), &'static str> {
            self.0.answer(Some(HUD), self.1, go)
        }
    }

    pub(crate) fn cards(st: &SharedState) -> Cards {
        Cards { events: st.events_tx.subscribe(), desk: st.confirm.clone(), seat: Some(st.confirm.seat(HUD)) }
    }

    impl Cards {
        pub(crate) async fn recv(&mut self) -> Option<(Question, Answer)> {
            loop {
                match self.events.recv().await {
                    Ok(DaemonEvent::Asked { question }) => {
                        let answer = Answer(self.desk.clone(), question.id);
                        return Some((question, answer));
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        }

        /// Whether nothing was asked since the last one.
        pub(crate) fn none_came(&mut self) -> bool {
            std::iter::from_fn(|| self.events.try_recv().ok()).all(|event| !matches!(event, DaemonEvent::Asked { .. }))
        }
    }

    type Shared = Arc<Mutex<SharedState>>;

    fn delete_album() -> Subject {
        Subject {
            kind: Kind::Erase,
            window: "1".into(),
            app_id: "firefox".into(),
            title: "Fotos".into(),
            private: false,
            object: None,
            role: "button".into(),
            name: "Excluir álbum".into(),
            page: Page::from_addresses(&["https://loja.exemplo.com/fotos".into()]),
            text: Text::None,
            keys: None,
            near: Vec::new(),
            about: String::new(),
            dialog: false,
            inside: String::new(),
            alike: false,
            blind: false,
        }
    }

    struct Room {
        shared: Shared,
        seen: Arc<StdMutex<Vec<serde_json::Value>>>,
        desk: Desk,
        cards: Cards,
    }

    async fn room(name: &str) -> Room {
        let (sock, seen) = fake_comp(&format!("confirm-{name}"), "ok");
        let shared = acting(&sock);
        let (desk, cards) = {
            let st = shared.lock().await;
            (st.confirm.clone(), cards(&st))
        };
        Room { shared, seen, desk, cards }
    }

    impl Room {
        /// The next question, once it is old enough to be answered.
        async fn asked(&mut self) -> (Question, Answer) {
            let card = tokio::time::timeout(Duration::from_secs(5), self.cards.recv()).await.expect("a question").unwrap();
            tokio::time::sleep(TOO_SOON + Duration::from_millis(20)).await;
            card
        }

        fn sent(&self) -> usize {
            inputs(&self.seen)
        }
    }

    /// Input that is let out with no look at the screen, which there is none of here.
    fn moves() -> [DiveInputOp; 1] {
        [DiveInputOp::PointerMoveAbs { x: 5.0, y: 5.0 }]
    }

    /// An action that needs the click and moves the pointer when it has it. `screens` is what it finds at
    /// each look, the last one from then on.
    async fn act(shared: &Shared, screens: Vec<Option<Subject>>) -> Result<(), String> {
        let looks = AtomicUsize::new(0);
        let screens = &screens;
        let looks = &looks;
        until_done(shared, |yes| async move {
            let i = looks.fetch_add(1, Ordering::Relaxed).min(screens.len() - 1);
            if let Some(now) = screens[i].clone().filter(|now| !yes.as_ref().is_some_and(|yes| yes.covers(now))) {
                return Ok(Try::Asks(now));
            }
            allows(screens[i].as_ref(), yes.as_ref())?;
            dispatch_ops(shared, &moves()).await.map(|_| Try::Done(()))
        })
        .await
    }

    async fn window_action(shared: &Shared, action: WmAction, by_user: bool) -> Result<(), String> {
        let comp = shared.lock().await.comp.clone();
        daemon_window_action(shared, task_gen(shared).await, &comp, &action, by_user).await
    }

    #[tokio::test]
    async fn it_acts_once_and_only_after_the_click() {
        let mut room = room("yes").await;
        let (shared, desk) = (Arc::clone(&room.shared), room.desk.clone());
        let user = async {
            let (ask, answer) = room.asked().await;
            assert_eq!(ask.line(), "Clico em «Excluir álbum»? · loja.exemplo.com");
            assert_eq!((room.sent(), ask.ttl_ms), (0, TTL.as_millis() as u64), "nothing before the click");
            answer.send(true).unwrap();
        };
        let (done, ()) = tokio::join!(act(&shared, vec![Some(delete_album())]), user);
        assert_eq!(done, Ok(()));
        assert_eq!(room.sent(), 1);
        assert!(!desk.is_open(), "the yes is spent");
        // what needs no click is not asked
        assert_eq!(act(&shared, vec![None]).await, Ok(()));
        assert_eq!(room.sent(), 2);
    }

    #[tokio::test]
    async fn the_brake_takes_a_yes_for_that_one_thing_and_no_other() {
        let room = room("brake").await;
        let close = |id: &str| WmAction::CloseWindow { id: id.into() };
        let window = |st: &SharedState, by_user| closing(st, &close("1"), by_user).unwrap();
        let shared = &room.shared;
        let admit = async |action: &Action<'_>| Brake::admit(shared, action).await.map(|_| ());
        let yes = Yes(window(&*shared.lock().await, false).unwrap());
        assert_eq!(admit(&Action::Window(&close("1"), Some(&yes))).await, Ok(()));
        assert_eq!(admit(&Action::Window(&close("1"), None)).await, Err(NOT_ASKED.into()));
        assert_eq!(admit(&Action::Window(&close("1"), Some(&Yes(delete_album())))).await, Err(CHANGED.into()));
        // a yes that nothing asks for was given for something else
        let focus = WmAction::FocusWindow { id: "1".into() };
        assert_eq!(admit(&Action::Window(&focus, Some(&yes))).await, Err(CHANGED.into()));
        // the window tells another title now
        shared.lock().await.wm_state.windows[0].title = "Conta *".into();
        assert_eq!(admit(&Action::Window(&close("1"), Some(&yes))).await, Err(CHANGED.into()));
        // the user's own words close a window, and not a terminal
        assert_eq!(admit(&Action::Shortcut(&close("1"), None)).await, Ok(()));
        shared.lock().await.wm_state.windows[0].app_id = "foot".into();
        assert_eq!(admit(&Action::Shortcut(&close("1"), None)).await, Err(NOT_ASKED.into()));
        assert_eq!(room.sent(), 0);
    }

    #[test]
    fn the_site_is_the_host_of_the_document() {
        let site = |addresses: &[&str]| match Page::from_addresses(&addresses.iter().map(|a| a.to_string()).collect::<Vec<_>>()) {
            Page::At { hosts, .. } => Some(hosts.join(" < ")),
            _ => None,
        };
        assert_eq!(site(&["https://banco.com.br@golpe.example/banco.com.br"]).as_deref(), Some("golpe.example"));
        assert_eq!(site(&["https://\u{430}pple.com/"]).as_deref(), Some("xn--pple-43d.com"));
        assert_eq!(site(&["https://pay.example/x", "https://loja.example/"]).as_deref(), Some("pay.example < loja.example"));
        for unknown in [&["about:blank"][..], &["data:text/html,x"], &["banco.com.br"], &[]] {
            assert_eq!(site(unknown), None, "{unknown:?}");
        }
    }

    #[test]
    fn the_text_is_in_no_log() {
        let send = Subject { kind: Kind::Send, text: Text::Words("segredo ".repeat(100)), ..delete_album() };
        let asked = question(1, &send);
        assert!(!format!("{:?} {asked:?}", send.text).contains("segredo"));
        let shown = asked.text.unwrap();
        assert!(shown.chars().count() <= TEXT_MAX && shown.ends_with('…'));
    }

    #[tokio::test]
    async fn a_yes_that_is_not_the_users_is_refused() {
        let mut room = room("forged").await;
        let (shared, desk) = (Arc::clone(&room.shared), room.desk.clone());
        let others = async {
            let (ask, answer) = room.asked().await;
            // another program, also the same binary started by one, and one that cannot be told
            for pid in [Some(1), Some(HUD + 1), None] {
                assert_eq!(desk.answer(pid, ask.id, true), Err(crate::peer::ONLY_THE_USER));
            }
            assert!(desk.answer(Some(HUD), ask.id + 1, true).is_err(), "another question");
            assert!(desk.is_open());
            drop(answer);
        };
        let (done, ()) = tokio::join!(act(&shared, vec![Some(delete_album())]), others);
        assert_eq!((done, room.sent()), (Err(NO_ANSWER.into()), 0));
    }

    #[tokio::test]
    async fn a_yes_to_the_keyboard_is_for_one_window_of_one_request() {
        let mut room = room("blind").await;
        let shared = Arc::clone(&room.shared);
        let blind = Subject { blind: true, keys: Some("a".into()), page: Page::None, object: None, ..delete_album() };
        let window = |id: &str, title: &str| WmWindow { id: id.into(), title: title.into(), ..WmWindow::default() };
        let here = window(&blind.window, &blind.title);
        let task = task_gen(&shared).await;
        for go in [false, true] {
            // a no is for the request, so the yes comes in another one
            let asks = Subject { ..blind.clone() };
            let user = async {
                let (question, answer) = room.asked().await;
                assert!(question.line().starts_with("Uso o teclado em «") && question.line().contains("até o fim deste pedido"));
                answer.send(go).unwrap();
            };
            assert!(!shared.lock().await.confirm.may_type(task, true, &here, &Page::None));
            if go {
                shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
            }
            let (done, ()) = tokio::join!(act(&shared, vec![Some(asks)]), user);
            assert_eq!(done.is_ok(), go, "{done:?}");
        }
        let desk = shared.lock().await.confirm.clone();
        let task = task + 1;
        let may = |task: u64, window: &WmWindow, page: &Page| desk.may_type(task, true, window, page);
        assert!(may(task, &here, &Page::None), "the yes counts once its first act went out");
        // it lets nothing else out: the door still wants a yes of its own for an act
        assert!(allows(Some(&delete_album()), None).is_err());
        // what an editor and a page count in front of the title is no other window
        assert!(may(task, &window(&blind.window, "*(2) Fotos"), &Page::None));
        // a new request, another window, another title and another page end it, also for who comes back
        let elsewhere = [
            (task + 1, here.clone(), Page::None),
            (task, window("other", &blind.title), Page::None),
            (task, window(&blind.window, "bash"), Page::None),
            (task, here.clone(), Page::Unknown),
        ];
        for (other, window, page) in elsewhere {
            desk.lets_type(task, &blind);
            assert!(may(task, &here, &Page::None));
            assert!(!may(other, &window, &page));
            assert!(!may(task, &here, &Page::None), "{window:?} came between");
        }
        // the compositor tells of another window, and nobody typed meanwhile
        let shows = |front: Option<&str>, title: &str| WmState {
            windows: vec![window(&blind.window, title), window("2", "x")],
            focused_window: front.map(str::to_string),
            ..WmState::default()
        };
        for (state, stays) in [
            (shows(None, "Fotos"), true),
            (shows(Some("1"), "* Fotos"), true),
            (shows(Some("2"), "Fotos"), false),
            (shows(None, "bash"), false),
            (WmState::default(), false),
        ] {
            desk.lets_type(task, &blind);
            desk.sees(&state);
            assert_eq!(may(task, &here, &Page::None), stays, "{state:?}");
        }
        desk.lets_type(task, &blind);
        desk.no_more_typing();
        assert!(!may(task, &here, &Page::None), "a terminal showed up");
        desk.lets_type(task, &blind);
        shared.lock().await.cancel_turn_and_drop_lease(lume_dive_core::protocol::DivePhase::Idle, None);
        assert!(!may(task, &here, &Page::None), "stopped");
    }

    #[tokio::test]
    async fn a_yes_to_the_keyboard_whose_act_did_not_go_out_lets_nothing_in() {
        let mut room = room("blind-changed").await;
        let shared = Arc::clone(&room.shared);
        let blind = Subject { blind: true, keys: Some("a".into()), page: Page::None, ..delete_album() };
        let user = async { room.asked().await.1.send(true).unwrap() };
        let other = Subject { window: "2".into(), ..blind.clone() };
        let (done, ()) = tokio::join!(act(&shared, vec![Some(blind.clone()), Some(other)]), user);
        assert_eq!(done, Err(CHANGED.into()));
        let here = WmWindow { id: blind.window.clone(), title: blind.title.clone(), ..WmWindow::default() };
        assert!(!room.desk.may_type(task_gen(&shared).await, true, &here, &Page::None));
    }

    #[test]
    fn a_count_or_a_mark_in_the_title_is_no_other_window() {
        for (a, b) in [("Inbox", "(1) Inbox"), ("(3) Inbox", "(12+) Inbox"), ("nota", "*nota"), ("nota", "nota *"), ("nota", "● nota"), ("(1)", "(1)")] {
            assert!(same_title(a, b, false) && same_title(b, a, false), "{a} {b}");
        }
        for (a, b) in [("Contrato (1).pdf", "Contrato (2).pdf"), ("(1)", "(2)"), ("(a) nota", "nota"), ("Inbox", "Inbox de Ana"), ("nota", "Nota"), ("", "(1) nota")] {
            assert!(!same_title(a, b, false), "{a} {b}");
        }
        // for what closes, a mark that came is work that nobody saved
        let close = Subject { kind: Kind::Close, title: "nota".into(), ..delete_album() };
        let now = |title: &str| Subject { title: title.into(), ..close.clone() };
        let yes = Yes(close.clone());
        assert!(yes.covers(&now("(1) nota")) && !yes.covers(&now("*nota")));
        let yes = Yes(delete_album());
        for (title, covers) in [("(1) Fotos", true), ("*Fotos", true), ("Vídeos", false)] {
            assert_eq!(yes.covers(&Subject { title: title.into(), ..delete_album() }), covers, "{title}");
        }
    }

    #[tokio::test]
    async fn the_same_act_asked_again_spends_no_other_question() {
        let mut room = room("again").await;
        let shared = Arc::clone(&room.shared);
        let photo = |name: &str, near: &str| Subject { name: name.into(), near: vec![near.into()], ..delete_album() };
        let user = async {
            for _ in 0..3 {
                room.asked().await.1.send(true).unwrap();
            }
        };
        let acts = async {
            assert_eq!(act(&shared, vec![Some(photo("Excluir 1", "a")), Some(photo("Excluir 1", "b"))]).await, Ok(()));
            assert_eq!(act(&shared, vec![Some(photo("Excluir 2", "a"))]).await, Ok(()), "the second act is still asked");
        };
        tokio::join!(acts, user);
        assert_eq!(act(&shared, vec![Some(photo("Excluir 3", "a"))]).await, Err(ENOUGH.into()));
    }

    #[test]
    fn the_user_reads_every_refusal_in_portuguese() {
        for why in [NO_ANSWER, SAID_NO, NOT_ASKED, NO_HUD, ENOUGH, TOO_LONG, PAGE_SILENT, TAKEN_BACK, CHANGED, WINDOW_GONE, ASKING, NOTHING_TO_SHOW] {
            let said = for_the_user(why).expect(why);
            assert!(said.chars().count() <= 70 && !said.contains("refused"), "{said}");
        }
    }

    #[tokio::test]
    async fn no_answer_is_a_no() {
        let mut room = room("silent").await;
        let shared = Arc::clone(&room.shared);
        let user = async {
            let card = room.asked().await;
            tokio::time::sleep(TTL + Duration::from_millis(200)).await;
            // it is late
            assert!(card.1.send(true).is_err());
        };
        let (done, ()) = tokio::join!(act(&shared, vec![Some(delete_album())]), user);
        assert_eq!(done, Err(NO_ANSWER.into()));
        assert_eq!(act(&shared, vec![Some(delete_album())]).await, Err(NO_ANSWER.into()));
        assert_eq!(room.sent(), 0);
    }

    #[tokio::test]
    async fn a_click_that_was_on_its_way_is_no_yes() {
        let mut room = room("soon").await;
        let shared = Arc::clone(&room.shared);
        let user = async { room.cards.recv().await.unwrap().1.send(true) };
        let (done, early) = tokio::join!(act(&shared, vec![Some(delete_album())]), user);
        assert!(early.is_err_and(|why| why.contains("too soon")));
        assert_eq!(done, Err(NO_ANSWER.into()));
        assert_eq!(room.sent(), 0);
    }

    #[tokio::test]
    async fn no_input_and_no_label_of_dive_comes_with_the_card_up() {
        let mut room = room("injected").await;
        let shared = Arc::clone(&room.shared);
        let label = OverlayItem::ClickPulse { id: "x".into(), x: 1.0, y: 1.0, color: OverlayColor::Cyan, ttl_ms: 5000 };
        shared.lock().await.push_overlays(vec![label.clone()]);
        let injected = async {
            let (_, answer) = room.asked().await;
            // a click right where the card is, from another task
            let click = lume_wm::DiveInputOp::PointerClick {
                x: Some(400.0),
                y: Some(150.0),
                button: lume_wm::DiveMouseButton::Left,
                count: 1,
            };
            assert_eq!(dispatch_ops(&shared, &[click]).await, Err(ASKING.into()));
            // nor anything else of Dive: a window over the card, an app that opens, a field
            let focus = WmAction::FocusWindow { id: "1".into() };
            for action in [Action::Lease, Action::Open, Action::Window(&focus, None), Action::Shortcut(&focus, None)] {
                assert_eq!(Brake::admit(&shared, &action).await.unwrap_err(), ASKING, "{action:?}");
            }
            let field = crate::scene::tests::element("Nome", 1.0, 1.0, false);
            let action = Action::Element { element: &field, touch: Touch::Focus };
            assert_eq!(Brake::admit(&shared, &action).await.unwrap_err(), ASKING);
            shared.lock().await.push_overlays(vec![label]);
            assert!(shared.lock().await.overlays.is_empty(), "nothing covers the card");
            assert_eq!(room.sent(), 0);
            answer.send(false).unwrap();
        };
        let (done, ()) = tokio::join!(act(&shared, vec![Some(delete_album())]), injected);
        assert_eq!(done, Err(SAID_NO.into()));
        // the others go on after it
        assert_eq!(as_task(&shared, dispatch_ops(&shared, &moves())).await, Ok("lume-comp"));
    }

    #[tokio::test]
    async fn what_changed_after_the_click_never_goes_out_with_the_old_yes() {
        let first = Subject { object: Some(ObjRef::for_test(":1.9", "/row/1")), near: vec!["Ana".into()], ..delete_album() };
        let page = |address: &str| Page::from_addresses(&[address.into()]);
        let changes = [
            // the same thing, with something new about it: asked again
            (Subject { title: "Vídeos".into(), ..first.clone() }, true),
            (Subject { name: "Excluir tudo".into(), ..first.clone() }, true),
            (Subject { text: Text::Words("another text".into()), ..first.clone() }, true),
            // a row that took over the button of another
            (Subject { near: vec!["Bia".into()], ..first.clone() }, true),
            // another thing: dropped. The next row of a list has the same role and the same name
            (Subject { object: Some(ObjRef::for_test(":1.9", "/row/2")), ..first.clone() }, false),
            (Subject { window: "2".into(), ..first.clone() }, false),
            (Subject { kind: Kind::Buy, ..first.clone() }, false),
            // another page of the same site with the same title
            (Subject { page: page("https://loja.exemplo.com/outra"), ..first.clone() }, false),
            (Subject { page: Page::Unknown, ..first.clone() }, false),
        ];
        for (i, (other, again)) in changes.into_iter().enumerate() {
            let questions = if again { 2 } else { 1 };
            for (screens, goes) in [
                (vec![Some(first.clone()), Some(other.clone())], again),
                (vec![Some(first.clone()), Some(other.clone()), Some(first.clone())], false),
                (vec![Some(first.clone()), None], false),
            ] {
                let gone = screens[1].is_none();
                let mut room = room(&format!("changed-{i}-{}-{goes}", screens.len())).await;
                let shared = Arc::clone(&room.shared);
                let user = async {
                    for _ in 0..if gone { 1 } else { questions } {
                        let (_, answer) = room.asked().await;
                        assert_eq!(room.sent(), 0, "{i}: not with the old yes");
                        answer.send(true).unwrap();
                    }
                };
                let (done, ()) = tokio::join!(act(&shared, screens), user);
                let expected = if goes { (Ok(()), 1) } else { (Err(CHANGED.into()), 0) };
                assert_eq!((done, room.sent()), expected, "{i}");
            }
        }
    }

    #[tokio::test]
    async fn everything_else_is_a_no() {
        for case in ["stop", "esc", "lock", "off", "guide", "hidden", "closed", "prompt"] {
            let mut room = room(case).await;
            let (shared, desk) = (Arc::clone(&room.shared), room.desk.clone());
            let user = async {
                let (_, answer) = room.asked().await;
                {
                    let mut st = shared.lock().await;
                    match case {
                        "stop" => st.cancel_turn_and_drop_lease(lume_dive_core::protocol::DivePhase::Idle, None),
                        "esc" => {
                            let id = st.lease.as_ref().expect("Esc twice is watched for").lease_id();
                            crate::daemon::on_lease_aborted(&mut st, id, DiveAbortReason::DoubleEscape);
                        }
                        "lock" => {
                            let id = st.lease.as_ref().expect("the lock is watched for").lease_id();
                            crate::daemon::on_lease_aborted(&mut st, id, DiveAbortReason::SessionLocked);
                        }
                        "off" => st.config.enabled = false,
                        "guide" => st.status.mode = DiveMode::Guide,
                        "hidden" => st.hud_visible = false,
                        "closed" => drop(room.cards.seat.take()),
                        _ => {
                            st.halt.fetch_add(1, Ordering::AcqRel);
                        }
                    }
                }
                if matches!(case, "stop" | "esc" | "lock") {
                    assert!(!desk.is_open(), "{case}: at once, and not when its task wakes up");
                }
                // a click that comes together with it does not win
                let _ = answer.send(true);
            };
            let (done, ()) = tokio::join!(act(&shared, vec![Some(delete_album())]), user);
            let why = if matches!(case, "hidden" | "closed") { NO_HUD } else { TAKEN_BACK };
            assert_eq!(done, Err(why.into()), "{case}");
            assert_eq!(room.sent(), 0, "{case}");
            assert!(!desk.is_open(), "{case}: the card is gone");
        }
    }

    #[tokio::test]
    async fn without_a_hud_or_a_lease_there_is_no_question() {
        let (sock, seen) = fake_comp("confirm-no-card", "ok");
        let shared = acting(&sock);
        assert_eq!(act(&shared, vec![Some(delete_album())]).await, Err(NO_HUD.into()));
        assert_eq!(inputs(&seen), 0);
        // no compositor watches for Esc twice
        let none = std::env::temp_dir().join("lume-dived-test-no-such.sock");
        let shared = acting(&none);
        let mut cards = cards(&*shared.lock().await);
        assert_eq!(act(&shared, vec![Some(delete_album())]).await, Err(TAKEN_BACK.into()));
        assert!(cards.none_came(), "nobody was asked");
    }

    #[tokio::test]
    async fn a_name_that_does_not_fit_is_refused_and_not_cut() {
        let room = room("long").await;
        assert_eq!(can_ask(&room.shared).await, Ok(()));
        let long = Subject { name: format!("{} Excluir álbum", "Confirmar leitura ".repeat(20)), ..delete_album() };
        assert_eq!(act(&room.shared, vec![Some(long)]).await, Err(TOO_LONG.into()));
        assert_eq!(room.sent(), 0);
    }

    #[tokio::test]
    async fn a_no_holds_for_the_request_and_a_new_one_asks_again() {
        let mut room = room("no").await;
        let shared = Arc::clone(&room.shared);
        for round in 0..2 {
            let user = async {
                let (_, answer) = room.asked().await;
                answer.send(false).unwrap();
            };
            let (done, ()) = tokio::join!(act(&shared, vec![Some(delete_album())]), user);
            assert_eq!(done, Err(SAID_NO.into()), "{round}");
            // the model tries again in the same request
            assert_eq!(act(&shared, vec![Some(delete_album())]).await, Err(SAID_NO.into()));
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
        }
        assert_eq!(room.sent(), 0);
    }

    #[tokio::test]
    async fn the_third_card_of_a_request_does_not_come() {
        let mut room = room("many").await;
        let shared = Arc::clone(&room.shared);
        let photo = |name: &str| vec![Some(Subject { name: name.into(), ..delete_album() })];
        for request in 0..2 {
            for (i, name) in ["Excluir foto 1", "Excluir foto 2"].iter().enumerate() {
                assert_eq!(can_ask(&shared).await, Ok(()));
                let user = async { room.asked().await.1.send(true).unwrap() };
                let (done, ()) = tokio::join!(act(&shared, photo(name)), user);
                assert_eq!((done, room.sent()), (Ok(()), request * 2 + i + 1));
            }
            assert_eq!(act(&shared, photo("Excluir foto 3")).await, Err(ENOUGH.into()));
            // it is known before anything is typed for it
            assert_eq!(can_ask(&shared).await, Err(ENOUGH.into()));
            assert!(room.cards.none_came(), "nobody was asked");
            assert_eq!(room.sent(), request * 2 + 2);
            // what needs no card goes on
            assert_eq!(as_task(&shared, dispatch_ops(&shared, &[DiveInputOp::PointerMoveAbs { x: 1.0, y: 1.0 }])).await, Ok("lume-comp"));
            room.seen.lock().unwrap().pop();
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
        }
    }

    #[tokio::test]
    async fn closing_a_window_is_asked_unless_the_user_said_just_that() {
        let mut room = room("close").await;
        let shared = Arc::clone(&room.shared);
        let close = || WmAction::CloseWindow { id: "1".into() };
        // other actions take nothing away
        assert_eq!(window_action(&shared, WmAction::MinimizeWindow { id: "1".into() }, false).await, Ok(()));
        assert_eq!(window_action(&shared, close(), true).await, Ok(()));
        let sent = |seen: &StdMutex<Vec<serde_json::Value>>| {
            seen.lock().unwrap().iter().filter(|r| r.to_string().contains("close")).count()
        };
        assert_eq!(sent(&room.seen), 1);
        // by the model, and in a terminal also by the user
        for (app, by_user) in [("firefox", false), ("foot", true), ("org.keepassxc.KeePassXC", true)] {
            {
                let window = &mut shared.lock().await.wm_state.windows[0];
                (window.app_id, window.title) = (app.into(), "Contas".into());
            }
            let user = async {
                let (ask, answer) = room.asked().await;
                let line = if app.contains("keepassxc") { "Fecho a janela que está na frente?" } else { "Fecho a janela «Contas»?" };
                assert_eq!(ask.line(), line, "the title of a private window is not shown");
                answer.send(false).unwrap();
            };
            let (done, ()) = tokio::join!(window_action(&shared, close(), by_user), user);
            assert_eq!(done, Err(SAID_NO.into()), "{app}");
            assert_eq!(sent(&room.seen), 1, "{app}");
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
        }
        let user = async {
            let (_, answer) = room.asked().await;
            answer.send(true).unwrap();
        };
        let (done, ()) = tokio::join!(window_action(&shared, close(), false), user);
        assert_eq!((done, sent(&room.seen)), (Ok(()), 2));
    }
}
