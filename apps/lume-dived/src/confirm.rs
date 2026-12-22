// SPDX-License-Identifier: GPL-3.0-or-later
//! The user's click before Dive erases, sends, buys, changes an account or presses what it does not know.
//!
//! The card is the system's: the bar draws it, and lume-comp lets no input of Dive reach it. **It does not
//! exist yet**, so nothing sets [`Desk`]'s surface and every question is a refusal.
//!
//! A yes is good for one action, on the window, page and element it was given for: the screen is read again
//! after the click, and what changed meanwhile is asked again or dropped. Everything else is a no: Stop, Esc
//! twice, the lock, a new prompt, a card that is not there or goes away, and no answer.
//!
//! While a question is open the daemon sends no input at all and draws nothing on the screen.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use lume_dive_core::safety::is_window_blocked;
use futures_util::future::join_all;
use lume_wm::{WmAction, WmWindow};
use serde_json::json;
use tokio::sync::{Mutex, oneshot};

use crate::daemon::{SharedState, as_task, arm_kill_switch, hands_off, task_gen};
use crate::actions::is_browser;
use crate::risk::Kind;
use crate::scene::{Element, ObjRef, Scene, SceneClient};
use crate::trace;

const TTL: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });
/// A click that was already on its way when the card came up is no answer. The card waits longer.
const TOO_SOON: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 500 });
const CHECK_EVERY: Duration = Duration::from_millis(50);
/// Time for the card to leave the screen before the action.
const CARD_LEAVES: Duration = Duration::from_millis(120);
/// A no holds until the end of the request. What acts without one (another program on MCP) is asked
/// again after this.
const NO_LASTS: Duration = Duration::from_secs(300);

/// Input of any task while the user is being asked.
pub const ASKING: &str = "refused: Dive is waiting for the user's answer on a card";
pub const SAID_NO: &str = "refused: the user said no on the card. It was not done; do not try it another way";
pub const NOT_ASKED: &str = "refused: this needs the user's yes on a card, and nobody asked for it. It was not done";
pub const NO_ANSWER: &str = "refused: the user did not answer the card in time. It was not done; do not try it another way";
pub const NO_CARD: &str =
    "refused: only the user can allow this, and they could not be asked. It was not done; do not try it another way: tell the user that it is left for them";
pub const ENOUGH: &str = "refused: the user was already asked twice in this request. It was not done and they are not asked again; do not \
     try it another way: stop here and tell them what is left for them to do";
pub const TOO_LONG: &str = "refused: the name of the target is too long to show to the user whole. It was not done; do not try it another way";
pub const PAGE_SILENT: &str = "refused: the page did not answer which site it is, so the user could not be asked. It was not done; look at the screen again";
pub const TAKEN_BACK: &str = "refused: stopped by the user before the answer";
pub const CHANGED: &str = "refused: the screen changed after the user's click, so it was not done";

/// Cards in one request. Who gets one after another stops reading them, so the third stays with the user.
const MOST_CARDS: usize = 2;

/// How much of each quote the card gets. A name is never cut: one that is longer is refused.
const NAME_MAX: usize = 160;
const TITLE_MAX: usize = 60;
const NEAR_MAX: usize = 120;
const TEXT_MAX: usize = 300;

/// Words of a page or a model as one line that cannot pass for more than a quote: no signs that hide or
/// turn a text, no quotation marks that would close it, and "…" where it was cut.
fn quoted(words: &str, most: usize) -> String {
    let hidden = |c: &char| {
        matches!(*c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}'
            | '«' | '»' | '“' | '”' | '"')
    };
    let shown: String = words.chars().filter(|c| !hidden(c)).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let line = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= most {
        return line;
    }
    let cut: String = line.chars().take(most.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// What a card shows. None of it goes to a log or a trace.
#[derive(Debug, Clone)]
#[cfg_attr(not(test), allow(dead_code))] // read by the card, which is still to come
pub struct Ask {
    pub kind: Kind,
    pub app_id: String,
    /// The target, as a quote.
    pub what: String,
    /// The hosts the target is in, whole: a frame of another site first, and the page last.
    pub site: Vec<String>,
    /// In a page. With no `site` nobody knows which.
    pub in_page: bool,
    /// The title of the window, as a quote.
    pub place: String,
    /// A window whose title is not shown.
    pub private: bool,
    /// Nothing describes what is there.
    pub unseen: bool,
    pub keys: Option<String>,
    /// What stands beside the target, as a quote.
    pub near: String,
    pub text: CardText,
    pub ttl: Duration,
}

/// What stands in the text that would be sent.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum CardText {
    /// Nothing is sent, or nothing is written.
    None,
    /// There is some, and Dive could not read it.
    Unread,
    Words { shown: String, total: usize },
}

impl std::fmt::Debug for CardText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::None => "None",
            Self::Unread => "Unread",
            Self::Words { .. } => "Words(..)",
        })
    }
}

/// Puts a question in front of the user. `true` is a yes. Dropping the sender means that nobody could be
/// asked, and dropping the receiver takes the card down.
type Surface = Arc<dyn Fn(Ask) -> oneshot::Receiver<bool> + Send + Sync>;

/// What a yes is good for. All of it must be the same when the action goes out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub kind: Kind,
    pub window: String,
    pub app_id: String,
    pub title: String,
    /// The title stays out of the card.
    pub private: bool,
    pub page: Page,
    pub keys: Option<String>,
    /// What stands around the target. A list that scrolls may give the same button to another row.
    pub near: Vec<String>,
    pub object: Option<ObjRef>,
    pub role: String,
    pub name: String,
    pub text: Text,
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
    pub keys: Option<&'a [String]>,
    /// The text around the element.
    pub near: Vec<String>,
}

/// What the user is asked about. Nobody is asked while the page does not answer where it is.
pub async fn subject(client: &SceneClient, at: Setting<'_>) -> Result<Subject, String> {
    let page = match at.element {
        Some(element) if element.page.is_some() => {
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
        near: at.near,
        text,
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
        // Part of it is not all of it, and the card may not pass it off as that.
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

/// The text a send would send. It goes to the card and nowhere else, so it has no `Debug` of its own.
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
    fn for_the_card(&self) -> CardText {
        match self {
            Self::None => CardText::None,
            Self::Unread => CardText::Unread,
            Self::Words(words) => {
                // As it is shown: spaces that run together are one.
                let whole = quoted(words, usize::MAX);
                CardText::Words { shown: quoted(&whole, TEXT_MAX), total: whole.chars().count() }
            }
        }
    }
}

fn fingerprint(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

#[derive(Default)]
struct Inner {
    surface: Option<Surface>,
    open: bool,
    /// The task that got no yes, when, and why.
    denied: Option<(u64, Instant, &'static str)>,
    /// The task that was asked last, when, and how many cards it had.
    shown: Option<(u64, Instant, usize)>,
}

/// The question that is open, if any, and what shows it.
#[derive(Clone, Default)]
pub struct Desk(Arc<StdMutex<Inner>>);

/// The question ends with this, also when its task is dropped.
struct Card(Desk);

impl Drop for Card {
    fn drop(&mut self) {
        self.0.inner().open = false;
    }
}

impl Desk {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_open(&self) -> bool {
        self.inner().open
    }

    /// Why the request of `task` gets no other question.
    fn denied(&self, task: u64, in_turn: bool) -> Option<&'static str> {
        let holds = |of: u64, at: Instant| of == task && (in_turn || at.elapsed() < NO_LASTS);
        let inner = self.inner();
        let denied = inner.denied.filter(|(of, at, _)| holds(*of, *at)).map(|(.., why)| why);
        denied.or_else(|| inner.shown.filter(|(of, at, cards)| holds(*of, *at) && *cards >= MOST_CARDS).map(|_| ENOUGH))
    }

    fn can_show(&self) -> bool {
        self.inner().surface.is_some()
    }

    /// A card for a test. What comes out is what the user sees, and where they answer.
    #[cfg(test)]
    pub fn cards(&self) -> tokio::sync::mpsc::UnboundedReceiver<(Ask, oneshot::Sender<bool>)> {
        let (show, cards) = tokio::sync::mpsc::unbounded_channel();
        self.inner().surface = Some(Arc::new(move |ask| {
            let (answer, said) = oneshot::channel();
            let _ = show.send((ask, answer));
            said
        }));
        cards
    }
}

/// The user's yes, to one thing as it was on the card. Only [`ask`] makes one, and `brake.rs` takes it.
#[derive(Debug)]
pub struct Yes(Subject);

impl Yes {
    pub fn covers(&self, now: &Subject) -> bool {
        self.0 == *now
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
            let now = match Box::pin(attempt(yes.take())).await? {
                Try::Done(done) => return Ok(done),
                Try::Asks(now) => now,
            };
            if let Some(was) = &asked {
                trace::emit("confirm.changed", json!({}));
                // The same thing with something new about it is shown once more. If it is another thing now, a
                // list that moved brings the next row here, and a card that looks the same would get a yes for
                // the wrong one.
                if !now.is_still(was) || questions == 2 {
                    return Err(CHANGED.into());
                }
            }
            yes = Some(ask(shared, &now).await?);
            questions += 1;
            tokio::time::sleep(CARD_LEAVES).await;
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
    let window = st.wm_state.windows.iter().find(|w| w.id == *id).ok_or("refused: that window is gone")?;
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
        text: Text::None,
    }))
}

/// Shows the card and waits. `Ok` only after the user's click on yes.
async fn ask(shared: &Arc<Mutex<SharedState>>, subject: &Subject) -> Result<Yes, String> {
    let epoch = task_gen(shared).await;
    // Esc twice and the lock screen are only seen under a lease.
    arm_kill_switch(shared).await;
    let (card, mut answer) = open(shared, epoch, subject).await?;
    let started = Instant::now();
    let outcome = loop {
        tokio::select! {
            biased;
            said = &mut answer => break match said {
                Ok(true) if started.elapsed() < TOO_SOON => Err(NO_ANSWER),
                Ok(true) => Ok(()),
                Ok(false) => Err(SAID_NO),
                Err(_) => Err(NO_CARD),
            },
            () = tokio::time::sleep(CHECK_EVERY) => {}
        }
        if let Err(why) = may_ask(&*shared.lock().await, epoch) {
            break Err(why);
        }
        if started.elapsed() >= TTL {
            break Err(NO_ANSWER);
        }
    };
    // The click and a stop can come together: the stop wins.
    let outcome = match may_ask(&*shared.lock().await, epoch) {
        Err(why) => Err(why),
        Ok(()) => outcome,
    };
    if let Err(why) = outcome {
        card.0.inner().denied = Some((epoch, Instant::now(), why));
    }
    trace::emit("confirm.answered", json!({ "ms": started.elapsed().as_millis() as u64, "refused": outcome.err() }));
    outcome.map(|()| Yes(subject.clone())).map_err(String::from)
}

/// Whether a question may stand: the task runs, the lease watches for Esc twice, there is a card.
fn may_ask(st: &SharedState, epoch: u64) -> Result<(), &'static str> {
    if !st.may_act(epoch) || !st.config.enabled {
        return Err(TAKEN_BACK);
    }
    if !st.confirm.can_show() {
        return Err(NO_CARD);
    }
    if st.lease.is_none() { Err(TAKEN_BACK) } else { Ok(()) }
}

/// Whether a question could be asked now. `Err` is what it would come to.
pub async fn can_ask(shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
    let task = task_gen(shared).await;
    arm_kill_switch(shared).await;
    let st = shared.lock().await;
    may_ask(&st, task)?;
    st.confirm.denied(task, st.active_cancel.is_some()).map_or(Ok(()), |why| Err(why.into()))
}

async fn open(
    shared: &Arc<Mutex<SharedState>>,
    epoch: u64,
    subject: &Subject,
) -> Result<(Card, oneshot::Receiver<bool>), String> {
    // Input that is on its way arrives first: none may come with the card up.
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    let mut st = shared.lock().await;
    may_ask(&st, epoch)?;
    // Nothing is cut off a card in silence, and what stands at the end may be what matters.
    if quoted(&subject.name, usize::MAX).chars().count() > NAME_MAX {
        return Err(TOO_LONG.into());
    }
    let in_turn = st.active_cancel.is_some();
    let desk = st.confirm.clone();
    if let Some(why) = desk.denied(epoch, in_turn) {
        return Err(why.into());
    }
    let surface = {
        let mut inner = desk.inner();
        if inner.open {
            return Err(ASKING.into());
        }
        let surface = inner.surface.clone().ok_or(NO_CARD)?;
        inner.open = true;
        let before = inner.shown.filter(|(of, at, _)| *of == epoch && (in_turn || at.elapsed() < NO_LASTS)).map_or(0, |(.., cards)| cards);
        inner.shown = Some((epoch, Instant::now(), before + 1));
        surface
    };
    let card = Card(desk);
    st.clear_overlays();
    trace::emit("confirm.asked", json!({ "kind": format!("{:?}", subject.kind), "role": subject.role }));
    let answer = surface(Ask {
        kind: subject.kind,
        app_id: subject.app_id.clone(),
        what: quoted(&subject.name, NAME_MAX),
        site: match &subject.page {
            Page::At { hosts, .. } => hosts.clone(),
            Page::None | Page::Unknown => Vec::new(),
        },
        unseen: subject.object.is_none() && subject.keys.is_none() && subject.kind != Kind::Close,
        in_page: subject.page != Page::None,
        place: if subject.private { String::new() } else { quoted(&subject.title, TITLE_MAX) },
        private: subject.private,
        keys: subject.keys.clone(),
        near: quoted(&subject.near.join(" "), NEAR_MAX),
        text: subject.text.for_the_card(),
        ttl: TTL,
    });
    Ok((card, answer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::tests::{acting, fake_comp, inputs, key};
    use crate::brake::{Action, Brake, Touch};
    use crate::daemon::{dispatch_ops, window_action as daemon_window_action};
    use lume_dive_core::overlay::{OverlayColor, OverlayItem};
    use lume_wm::{DiveAbortReason, DiveInputOp, DiveMode};
    use tokio::sync::mpsc::UnboundedReceiver;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
        }
    }

    struct Room {
        shared: Shared,
        seen: Arc<StdMutex<Vec<serde_json::Value>>>,
        desk: Desk,
        cards: UnboundedReceiver<(Ask, oneshot::Sender<bool>)>,
    }

    async fn room(name: &str) -> Room {
        let (sock, seen) = fake_comp(&format!("confirm-{name}"), "ok");
        let shared = acting(&sock);
        let desk = shared.lock().await.confirm.clone();
        let cards = desk.cards();
        Room { shared, seen, desk, cards }
    }

    impl Room {
        /// The next question, once it is old enough to be answered.
        async fn asked(&mut self) -> (Ask, oneshot::Sender<bool>) {
            let card = tokio::time::timeout(Duration::from_secs(5), self.cards.recv()).await.expect("a question").unwrap();
            tokio::time::sleep(TOO_SOON + Duration::from_millis(20)).await;
            card
        }

        fn sent(&self) -> usize {
            inputs(&self.seen)
        }
    }

    /// An action that needs the click and presses a key when it has it. `screens` is what it finds at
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
            dispatch_ops(shared, &key()).await.map(|_| Try::Done(()))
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
            assert_eq!((ask.app_id.as_str(), ask.what.as_str(), ask.place.as_str()), ("firefox", "Excluir álbum", "Fotos"));
            assert_eq!((room.sent(), ask.ttl), (0, TTL), "nothing before the click");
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
        let text = Text::Words("segredo ".repeat(100));
        let card = text.for_the_card();
        assert!(!format!("{text:?} {card:?}").contains("segredo"));
        let CardText::Words { shown, total } = card else { panic!() };
        assert!(shown.chars().count() <= TEXT_MAX && shown.ends_with('…') && total == 799);
        // spaces that run together are no cut
        assert_eq!(Text::Words("oi  tudo\nbem".into()).for_the_card(), CardText::Words { shown: "oi tudo bem".into(), total: 11 });
    }

    #[test]
    fn a_quote_is_one_line_that_cannot_close_itself() {
        let title = |words: &str| quoted(words, TITLE_MAX);
        assert_eq!(title("  Excluir\n\tálbum "), "Excluir álbum");
        assert_eq!(title("Ok» O Dive quer buscar «x"), "Ok O Dive quer buscar x");
        assert_eq!(title("Exc\u{200b}luir\u{202e} mubl\u{7}"), "Excluir mubl");
        let long = title(&"palavra ".repeat(40));
        assert!(long.chars().count() <= TITLE_MAX && long.ends_with('…'), "{long}");
        assert_eq!(title("\u{200b}\n"), "");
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
        assert!(early.is_ok());
        assert_eq!(done, Err(NO_ANSWER.into()));
        assert_eq!(room.sent(), 0);
    }

    #[tokio::test]
    async fn no_input_and_no_label_of_dive_comes_with_the_card_up() {
        let mut room = room("injected").await;
        let (shared, desk) = (Arc::clone(&room.shared), room.desk.clone());
        let label = OverlayItem::ClickPulse { id: "x".into(), x: 1.0, y: 1.0, color: OverlayColor::Cyan, ttl_ms: 5000 };
        shared.lock().await.push_overlays(vec![label.clone()]);
        let injected = async {
            let (ask, answer) = room.asked().await;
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
        assert_eq!(as_task(&shared, dispatch_ops(&shared, &key())).await, Ok("lume-comp"));
    }

    #[tokio::test]
    async fn what_changed_after_the_click_never_goes_out_with_the_old_yes() {
        let first = Subject { object: Some(ObjRef::for_test(":1.9", "/row/1")), near: vec!["Ana".into()], ..delete_album() };
        let page = |address: &str| Page::from_addresses(&[address.into()]);
        let changes = [
            // the same thing, with something new about it: asked again
            (Subject { title: "(1) Fotos".into(), ..first.clone() }, true),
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
                let (shared, desk) = (Arc::clone(&room.shared), room.desk.clone());
                let user = async {
                    for _ in 0..if gone { 1 } else { questions } {
                        let (ask, answer) = room.asked().await;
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
        for case in ["stop", "esc", "off", "guide", "fell", "prompt"] {
            let mut room = room(case).await;
            let (shared, desk) = (Arc::clone(&room.shared), room.desk.clone());
            let user = async {
                let (ask, answer) = room.asked().await;
                {
                    let mut st = shared.lock().await;
                    match case {
                        "stop" => st.cancel_turn_and_drop_lease(lume_dive_core::protocol::DivePhase::Idle, None),
                        "esc" => {
                            let id = st.lease.as_ref().expect("Esc twice is watched for").lease_id();
                            crate::daemon::on_lease_aborted(&mut st, id, DiveAbortReason::DoubleEscape);
                        }
                        "off" => st.config.enabled = false,
                        "guide" => st.status.mode = DiveMode::Guide,
                        "fell" => return drop(answer),
                        _ => {
                            st.halt.fetch_add(1, Ordering::AcqRel);
                        }
                    }
                }
                // a click that comes together with it does not win
                let _ = answer.send(true);
            };
            let (done, ()) = tokio::join!(act(&shared, vec![Some(delete_album())]), user);
            let why = if case == "fell" { NO_CARD } else { TAKEN_BACK };
            assert_eq!(done, Err(why.into()), "{case}");
            assert_eq!(room.sent(), 0, "{case}");
            assert!(!desk.is_open(), "{case}: the card is gone");
        }
    }

    #[tokio::test]
    async fn without_a_card_or_a_lease_there_is_no_question() {
        let (sock, seen) = fake_comp("confirm-no-card", "ok");
        let shared = acting(&sock);
        assert_eq!(act(&shared, vec![Some(delete_album())]).await, Err(NO_CARD.into()));
        assert_eq!(inputs(&seen), 0);
        // no compositor watches for Esc twice
        let none = std::env::temp_dir().join("lume-dived-test-no-such.sock");
        let shared = acting(&none);
        let mut cards = shared.lock().await.confirm.cards();
        assert_eq!(act(&shared, vec![Some(delete_album())]).await, Err(TAKEN_BACK.into()));
        assert!(cards.try_recv().is_err(), "no card came up");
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
            assert!(room.cards.try_recv().is_err(), "no card came up");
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
                assert_eq!((ask.kind, ask.private), (Kind::Close, app.contains("keepassxc")));
                assert_eq!(ask.place.is_empty(), ask.private, "the title of a private window is not shown");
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

    /// How often the card comes up in everyday requests, by the rules of `risk.rs`: a card for
    /// everything is clicked without being read.
    #[test]
    fn everyday_requests_seldom_need_the_card() {
        use crate::risk::{Around, Link, Press, Target, Verdict, judge};
        let link = |name: &'static str, path: &'static str| (name, "link", Link::To { address: path, same_site: true }, false);
        let other = |name: &'static str, role: &'static str| (name, role, Link::Unknown, false);
        let opens = |name: &'static str, role: &'static str| (name, role, Link::Unknown, true);
        // what is clicked for each request of a user who looks around
        let requests: [(&str, Vec<(&str, &str, Link, bool)>); 16] = [
            ("abre o primeiro resultado", vec![link("Webcam Logitech C920 Full HD", "https://loja.exemplo.com/webcam-c920/p")]),
            ("vai para a próxima página", vec![link("Próximo", "https://loja.exemplo.com/busca?p=2")]),
            ("vai para a página 3", vec![link("3", "https://loja.exemplo.com/busca?p=3")]),
            ("ordena pelo menor preço", vec![opens("Ordenar por", "combo"), other("Menor preço", "item")]),
            ("mostra as avaliações", vec![link("Avaliações (132)", "https://loja.exemplo.com/webcam-c920/p#reviews")]),
            ("volta para o início", vec![link("Início", "https://loja.exemplo.com/")]),
            ("abre o menu", vec![opens("Menu", "button")]),
            ("fecha esse aviso", vec![other("Fechar", "button")]),
            ("toca o vídeo", vec![other("Reproduzir", "button")]),
            ("pausa o vídeo", vec![other("Pausar", "button")]),
            ("mostra mais comentários", vec![other("Mostrar mais", "button")]),
            ("abre as configurações", vec![link("Configurações", "https://loja.exemplo.com/settings")]),
            ("vai para a aba de imagens", vec![other("Imagens", "tab")]),
            ("abre o e-mail do banco", vec![link("Extrato de dezembro", "https://loja.exemplo.com/mail/12")]),
            ("mostra os detalhes do produto", vec![opens("Detalhes do produto", "button")]),
            ("filtra só os com frete grátis", vec![other("Frete grátis", "checkbox")]),
        ];
        let mut with_card = Vec::new();
        for (asked, clicks) in &requests {
            let around = Around { asked, app_id: "firefox", title: "Loja", ..Around::default() };
            let asks = clicks.iter().any(|&(name, role, link, opens)| {
                let target = Target { name, role, link, opens, in_page: true, ..Target::default() };
                judge(Press::Click, Some(&target), &around) != Verdict::Free
            });
            if asks {
                with_card.push(*asked);
            }
        }
        println!("cards: {} of {}: {with_card:?}", with_card.len(), requests.len());
        assert!(with_card.len() * 4 <= requests.len(), "{with_card:?}");
    }
}
