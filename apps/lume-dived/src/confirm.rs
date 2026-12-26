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

use lume_dive_core::clock::now_ms;
use lume_dive_core::protocol::DaemonEvent;
use lume_dive_core::question::{Already, Deal, Does, FILE_NAME_MAX, FORM_MAX, InApp, NAME_MAX, Place, Question, TEXT_MAX, TITLE_MAX, Which, pt, quoted};
use lume_dive_core::safety::is_window_blocked;
use futures_util::future::join_all;
use lume_wm::{DiveInputOp, WmAction, WmState, WmWindow};
use serde_json::json;
use tokio::sync::{Mutex, broadcast, oneshot};

use crate::brake::{Action, Brake, closes_what_was_asked};
use crate::daemon::{SharedState, as_task, arm_kill_switch, hands_off, refresh_windows, task_gen};
use crate::actions::{CUTS_SIGNS, ENTER_LEFT, NO_NAME, UNKNOWN_TARGET, is_browser, is_left, what_it_does};
use crate::risk::{self, Kind, Tells};
use crate::scene::{Element, ObjRef, Scene, SceneClient};
use crate::times::{self, Part};
use crate::{deal, trace};

const TTL: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });
/// A click that was already on its way when the question came up is no answer. The HUD waits longer.
pub(crate) const TOO_SOON: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 500 });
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
pub const ENOUGH_OF_THE_DIRECT: &str = "refused: the user was already asked ten times in this request. It was not done and they are not asked again; tell them what is left";
pub const TOO_LONG: &str = "refused: the name or the folder of the target is too long to show to the user whole. It was not done; do not try it another way";
pub const PAGE_SILENT: &str = "refused: the page did not answer which site it is, so the user could not be asked. It was not done; look at the screen again";
pub const TAKEN_BACK: &str = "refused: stopped by the user before the answer";
pub const CHANGED: &str = "refused: the screen changed after the user's click, so it was not done";

pub const WINDOW_GONE: &str = "refused: that window is gone";
/// Two windows that a question would call the same.
pub const TWINS: &str = "refused: another window looks just like that one, by its title too, so the user could not tell which one would close. \
     It was not done: tell them to bring the one they mean to the front and ask again";
/// The entry that the user said yes to was in it, and another menu may have the same name for another thing.
pub const MENU_CLOSED: &str = "refused: the menu closed while the user was asked, so nothing was pressed in it. They have to ask again";

/// The end of a refusal that a question could have been, see [`left_for_them`].
pub const OPEN_IT: &str = ". With Lume Dive open they could also be asked";
/// Begins the refusal of a payment on a screen that asks for a secret. The words for the user follow.
const PAY_IS_YOURS: &str = "refused: this is for the user to press (the screen that pays asks for a secret). It was not done; do not try it another way, tell them: ";

/// The app id of lume-edit.
const EDITOR: &str = "org.lumeos.Edit";

/// Questions in one request. Who gets one after another stops reading them, so the third stays with the user.
const MOST_QUESTIONS: usize = 2;
/// And of the direct Dive, which asks before each act of its kinds also when that was ordered.
const MOST_OF_THE_DIRECT: usize = 10;

/// What a yes is good for. All of it must be the same when the action goes out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub kind: Kind,
    pub window: String,
    pub app_id: String,
    pub title: String,
    /// The title stays out of the question.
    pub private: bool,
    /// What the question says of a window that closes, when its title does not tell which one it is. It is part of the
    /// yes: whoever was asked about the one in front did not mean the same window once it is behind.
    pub which: Option<Which>,
    pub page: Page,
    pub keys: Option<String>,
    /// What stands around the target. A list that scrolls may give the same button to another row.
    pub near: Vec<String>,
    /// Of `near`, the headings and the names of controls.
    pub heads: Vec<String>,
    /// Of `near`, what tells why this is asked. In a dialog all that it says.
    pub about: String,
    pub dialog: bool,
    /// What is written on the target, when that is not its name.
    pub inside: String,
    /// All of it.
    pub written: Vec<String>,
    /// What it takes and for whom, when it pays.
    pub deal: Deal,
    /// What another app gets by it.
    pub gains: Vec<String>,
    /// Another one on the screen has the same name.
    pub alike: bool,
    /// It was asked before and something about it changed, so the question shows more.
    pub again: bool,
    pub object: Option<ObjRef>,
    pub role: String,
    pub name: String,
    pub text: Text,
    /// A field that may go out as well did not say what it holds, so nobody will see that it changed. Known only right before it is asked.
    pub unread: bool,
    /// The fields that do not tell their text as one, see [`Subject::shows`].
    pub parts: Parts,
    /// `name` is what the model calls it: nothing on the screen says what it is.
    pub guess: bool,
    /// It is an entry of an open menu.
    pub in_menu: bool,
    /// Another one of its kind went out in this request.
    pub already: bool,
    /// `text` is what is left without the signs that this program would change.
    pub cut: bool,
    /// For an app of LumeOS, and for a file that may run.
    pub app: Option<AppAsk>,
}

/// What stands in for an element where no app describes any: the act as it goes out and where its window is.
/// It is compared whole, and what differs in it is another act: that one is dropped and not asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppAsk {
    does: Does,
    /// Of the raw title, the name in the question and the whole batch. The title alone is not enough:
    /// [`same_title`] takes "(1) foto.jpg" and "(2) foto.jpg" for one window.
    input: u64,
    /// Of the window, for a click: a point says nothing once the window moved.
    place: Option<(i32, i32, i32, i32)>,
}

/// What `lumeos_apps.rs` gives a question. The words around it are in `question.rs`.
#[derive(Clone, PartialEq, Eq)]
pub struct Asks {
    pub does: Does,
    /// The name in the title, or what the model calls the target when `does` says that it is a guess.
    pub what: String,
    pub keys: Option<String>,
    pub text: Option<String>,
}

/// The words are the user's: they go to the HUD and to no log.
impl std::fmt::Debug for Asks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Asks({:?})", self.does)
    }
}

impl Subject {
    /// A window and nothing in it.
    fn of_window(kind: Kind, window: &WmWindow) -> Self {
        Self {
            kind,
            window: window.id.clone(),
            app_id: window.app_id.clone(),
            title: window.title.clone(),
            private: false,
            which: None,
            page: Page::None,
            object: None,
            role: String::new(),
            name: String::new(),
            keys: None,
            near: Vec::new(),
            heads: Vec::new(),
            about: String::new(),
            dialog: false,
            inside: String::new(),
            written: Vec::new(),
            deal: Deal::default(),
            gains: Vec::new(),
            alike: false,
            again: false,
            text: Text::None,
            unread: false,
            parts: Parts::default(),
            guess: false,
            in_menu: false,
            already: false,
            cut: false,
            app: None,
        }
    }

    /// For what an app of LumeOS would do with `ops`.
    #[allow(dead_code)] // `lumeos_apps.rs` comes with its own branch
    pub fn of_app(kind: Kind, window: &WmWindow, asks: Asks, ops: &[DiveInputOp]) -> Self {
        let presses = ops.iter().any(|op| !matches!(op, DiveInputOp::KeySym { .. } | DiveInputOp::KeyCombo { .. } | DiveInputOp::TypeText { .. }));
        // The editor puts its mark of what is not saved there by itself, maybe while the user reads. In any other
        // app it is part of a name. Where the whole text goes, one that changed since is another text.
        let marked = window.app_id == EDITOR && kind != Kind::Close && asks.does != Does::InApp(InApp::ChangeAll);
        let title = window.title.strip_prefix("\u{2022} ").filter(|_| marked).unwrap_or(&window.title);
        let app = AppAsk {
            does: asks.does,
            input: fingerprint(&format!("{:?}", (title, &asks.what, ops))),
            place: presses.then_some((window.x, window.y, window.width, window.height)),
        };
        let text = asks.text.map(|text| Text::Read { fields: vec![Field { name: String::new(), text, code: false }], unread: false });
        Self { name: asks.what, keys: asks.keys, text: text.unwrap_or_default(), app: Some(app), ..Self::of_window(kind, window) }
    }

    /// For the file `name` of `folder`, which may run. `starts` is the program and all that it gets, with the
    /// path as the disk has it: the two that are shown may leave signs out.
    #[allow(dead_code)] // `named.rs` comes with its own branch
    pub fn of_program(name: &str, folder: &str, starts: &[String]) -> Self {
        let app = AppAsk { does: Does::InApp(InApp::OpenProgram), input: fingerprint(&format!("{:?}", (name, folder, starts))), place: None };
        Self { name: name.into(), about: folder.into(), app: Some(app), ..Self::of_window(Kind::Other, &WmWindow::default()) }
    }

    /// Whether its window has to be in front again for the act. One that closes needs no front, and a program
    /// that opens is in no window yet.
    fn needs_front(&self) -> bool {
        self.role != "window" && self.app.as_ref().is_none_or(|app| app.does != Does::InApp(InApp::OpenProgram))
    }

    /// Whether this closes what shows that it is not saved, or is the button that throws it away.
    fn loses(&self) -> bool {
        let near: Vec<&str> = self.near.iter().map(String::as_str).collect();
        let target = risk::Target { name: &self.name, role: &self.role, ..Default::default() };
        if self.role == "button" && self.keys.is_none() && risk::answers_for_what_is_not_saved(&target, &risk::Around { near: &near, dialog: self.dialog, ..Default::default() }) {
            return true;
        }
        self.kind == Kind::Close && !self.dialog && (self.near.iter().chain([&self.title]).any(|text| risk::is_unsaved(text)) || self.app_id != EDITOR && risk::is_dotted(&self.title))
    }

    /// Whether the question shows all of the name. Nothing is cut off it in silence, and what stands at the end may
    /// be what matters. A text may be longer: it is shown with "…", and all of it is compared after the yes.
    fn fits(&self) -> bool {
        let within = |text: &str, most: usize| quoted(text, usize::MAX).chars().count() <= most;
        if self.app.is_none() {
            return within(&self.name, NAME_MAX);
        }
        within(&self.name, FILE_NAME_MAX) && within(&self.about, FILE_NAME_MAX)
    }

    /// To call with what `says` tells of each field that was read right before the question.
    pub(crate) fn shows(&mut self, says: impl Fn(&ObjRef) -> Option<String>) {
        self.parts.fields.iter_mut().for_each(|part| part.says = says(&part.obj));
    }

    /// The text of the question: with what the parts of a field say, and with that something was not read wherever that is so.
    fn shown_text(&self) -> Text {
        /// Where a picture stands among the words.
        const PICTURE: &str = " (figura) ";
        let is_all_there = self.parts.fields.iter().all(|part| part.says.is_some());
        let said = self.parts.fields.iter().filter_map(|part| Some(Field { name: part.name.clone(), text: part.says.as_ref()?.replace('\u{fffc}', PICTURE), code: part.code }));
        let mut fields = if let Text::Read { fields, .. } = &self.text { fields.clone() } else { Vec::new() };
        let had = fields.len();
        fields.extend(said.filter(|field| !field.text.trim().is_empty()));
        // What the parts did not say was unread before, and nothing else was if they are all there.
        let was_unread = match &self.text {
            Text::Read { unread, .. } => *unread && (self.parts.fields.is_empty() || !is_all_there || self.parts.has_more),
            _ => !is_all_there || self.parts.has_more,
        };
        match &self.text {
            Text::Read { .. } => Text::Read { fields, unread: was_unread || self.unread },
            _ if fields.len() > had => Text::Read { fields, unread: was_unread || self.unread },
            // Each of them said that it is empty.
            Text::Unread | Text::Unseen if !self.parts.fields.is_empty() && is_all_there && !self.parts.has_more => Text::None,
            text => text.clone(),
        }
    }

    /// Whether this sends what nobody could read, and the user has to look at it.
    pub fn is_unseen(&self) -> bool {
        self.kind == Kind::Send && (self.shown_text() == Text::Unseen || self.tells_of_nothing())
    }

    /// Whether some of it was not read and the text that the question shows does not say so.
    fn tells_of_nothing(&self) -> bool {
        self.unread && !matches!(self.shown_text(), Text::Read { .. })
    }

    /// Whether this is the thing `asked` was about, whatever else about it changed.
    fn is_still(&self, asked: &Self) -> bool {
        self.kind == asked.kind
            && self.window == asked.window
            && self.object == asked.object
            && self.page == asked.page
            && self.keys == asked.keys
            && self.app == asked.app
    }

    /// Whether a text still goes where it went when `asked` was shown. A chat gets messages while the user
    /// reads, and those only add to what is there: all that was there still is, in the same order. When one of
    /// them is gone it may be another conversation with the same title and address, however many labels of the
    /// app stay. Headings and names of controls prove no conversation, nor do clocks, counts and the
    /// hints that every chat shows: where nothing else was read, or the text was not, nothing is let through.
    fn goes_where(&self, asked: &Self) -> bool {
        let proves = asked.near.iter().any(|text| !asked.heads.contains(text) && !goes_by(text) && !is_hint(text));
        let mut are = self.near.iter();
        self.kind == Kind::Send
            && self.keys.is_none()
            && self.app.is_none()
            && asked.app.is_none()
            && !(self.dialog || asked.dialog || asked.alike)
            && asked.text.is_whole()
            && asked.heads.iter().all(|head| self.heads.contains(head))
            && proves
            && asked.near.iter().all(|was| are.any(|is| same_said(was, is)))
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
    /// The headings of it.
    pub heads: Vec<String>,
    pub dialog: bool,
    /// The text on the element.
    pub inside: Vec<String>,
    /// Another one on the screen has the same name.
    pub alike: bool,
    /// What the model calls it, when nobody knows what it is.
    pub guess: Option<&'a str>,
    /// It is an entry of an open menu.
    pub in_menu: bool,
    /// See [`Subject::already`].
    pub already: bool,
}

impl<'a> Setting<'a> {
    /// Something that nobody describes.
    pub fn new(kind: Kind, window: &'a WmWindow, scene: &'a Scene) -> Self {
        Self { kind, window, scene, element: None, in_page: false, keys: None, near: Vec::new(), heads: Vec::new(), dialog: false, inside: Vec::new(), alike: false, guess: None, in_menu: false, already: false }
    }

    /// Of the text around, what tells why this is asked.
    fn about(&self) -> String {
        let button = |text: &&String| self.scene.elements.iter().any(|e| e.role == "button" && e.name == **text);
        // The other buttons are no part of what a dialog says, unless it says nothing else.
        let said: Vec<String> = self.near.iter().filter(|text| !button(text)).cloned().collect();
        let tells = match self.element {
            _ if self.dialog => Tells::All,
            // "OK" on a card that does not say it is a dialog.
            Some(element) if self.keys.is_none() && risk::is_neutral(&element.name) => Tells::Risks,
            _ => Tells::Warnings,
        };
        risk::telling(if said.is_empty() { &self.near } else { &said }, tells, TEXT_MAX)
    }

    fn inside(&self) -> String {
        let whole = risk::telling(&self.inside, Tells::All, usize::MAX);
        let called = self.element.is_some_and(|e| risk::same_words(&e.name, &whole));
        if called { String::new() } else { risk::telling(&self.inside, Tells::All, TEXT_MAX) }
    }

    fn heads(&self) -> Vec<String> {
        let control = |text: &String| self.scene.elements.iter().any(|e| e.name == *text);
        self.near.iter().filter(|text| self.heads.contains(text) || control(text)).cloned().collect()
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
    let mut parts = Parts::default();
    let text = match (at.kind, at.element) {
        (Kind::Send, Some(field)) if field.is_editable() => text_of(client, field, &at.window.title, &mut parts).await,
        // An amount or a name in a form is what it pays, and one that changes takes the yes back.
        (Kind::Send | Kind::Pay, Some(_)) => text_of_form(client, at.scene, &at.window.title, &mut parts).await,
        // A key goes to a field, and the window does not tell of one.
        (Kind::Send, None) if at.keys.is_some() => Text::Unseen,
        _ => Text::None,
    };
    let deal = match (at.kind, at.element) {
        (Kind::Pay, Some(element)) => {
            let fields = match &text {
                Text::Read { fields, .. } => fields.iter().filter(|field| !field.code).map(|field| (field.name.as_str(), field.text.as_str())).collect(),
                _ => Vec::new(),
            };
            // A field has no text of its own that says what is paid.
            let own: Vec<&str> = [element.name.as_str()].into_iter().chain(at.inside.iter().map(String::as_str)).filter(|_| !element.is_editable()).collect();
            deal::read(&own, &at.near, &fields)
        }
        _ => Deal::default(),
    };
    Ok(Subject {
        kind: at.kind,
        window: at.window.id.clone(),
        app_id: at.window.app_id.clone(),
        title: at.window.title.clone(),
        // A window on the blocklist gets no input, so it does not come this far.
        private: false,
        // Keys go to the window in front, and the question says so.
        which: None,
        page,
        object: at.element.map(|e| e.obj.clone()),
        role: at.element.map(|e| e.role.to_string()).unwrap_or_default(),
        name: match (at.element, at.kind) {
            (Some(element), _) => element.name.clone(),
            (None, Kind::Close) if at.keys.is_some() => "o que está na frente nessa janela".into(),
            _ => at.guess.unwrap_or_default().trim().to_string(),
        },
        keys: at.keys.map(|keys| keys.join("+")),
        about: at.about(),
        dialog: at.dialog,
        inside: at.inside(),
        heads: at.heads(),
        written: at.inside,
        gains: if at.kind == Kind::LetIn { deal::gains(&at.near) } else { Vec::new() },
        deal,
        near: at.near,
        again: false,
        alike: at.alike,
        text,
        unread: false,
        parts,
        guess: at.element.is_none() && at.guess.is_some(),
        in_menu: at.in_menu,
        already: at.already,
        cut: false,
        app: None,
    })
}

/// Whether `field` may hold a code, which nobody needs to read on a question. What it is for may stand only in
/// the title of the window. One that does not tell what stands around it may.
async fn is_code(client: &SceneClient, field: &Element, title: &str) -> bool {
    // By the name alone most of them are none, and nothing is asked for those.
    if !risk::is_code(&field.name, &["código".to_string()]) {
        return false;
    }
    risk::is_code(&field.name, &[title.to_string()]) || client.text_around(field).await.is_none_or(|text| risk::is_code(&field.name, &text.near))
}

/// `field` is no password: those are refused before anything is asked.
async fn text_of(client: &SceneClient, field: &Element, title: &str, parts: &mut Parts) -> Text {
    let (text, code) = tokio::join!(client.read_text(field), is_code(client, field, title));
    match text {
        Some(text) => Text::Read { fields: vec![Field { name: String::new(), text, code }], unread: false },
        None => {
            parts.fields.push(Piece { obj: field.obj.clone(), name: String::new(), code, says: None });
            by_parts(client, &[field]).await
        }
    }
}

/// Of fields that do not tell their text as one: whether their parts do.
async fn by_parts(client: &SceneClient, fields: &[&Element]) -> Text {
    const TOLD_IN: Duration = Duration::from_millis(300);
    let tell = join_all(fields.iter().map(|field| tokio::time::timeout(TOLD_IN, client.text_in(&field.obj)))).await;
    if tell.into_iter().any(|says| says.is_ok_and(|says| says.is_some())) { Text::Unread } else { Text::Unseen }
}

/// What stands in the fields that a "Send" button may send: nobody says which ones it takes. A password or the
/// number of a card is not even read.
async fn text_of_form(client: &SceneClient, scene: &Scene, title: &str, parts: &mut Parts) -> Text {
    const MOST: usize = 12;
    // The address bar is a field of the browser, not of the page.
    let paged = scene.elements.iter().any(|e| e.page.is_some());
    let fields: Vec<&Element> = scene
        .elements
        .iter()
        .filter(|e| e.is_editable() && !e.is_password() && !risk::is_secret(e.role, &e.name) && !e.offscreen && (e.page.is_some() || !paged))
        .take(MOST + 1)
        .collect();
    let read = join_all(fields.iter().take(MOST).map(|field| async { tokio::join!(client.read_text(field), is_code(client, field, title)) })).await;
    let mut unread = fields.len() > MOST;
    parts.has_more = unread;
    let mut found = Vec::new();
    for (field, (text, code)) in fields.iter().zip(read) {
        match text {
            Some(text) if text.trim().is_empty() => {}
            Some(text) => found.push(Field { name: field.name.clone(), text, code }),
            None => {
                parts.fields.push(Piece { obj: field.obj.clone(), name: field.name.clone(), code, says: None });
                unread = true;
            }
        }
    }
    match (found.is_empty(), unread) {
        (true, true) => by_parts(client, &fields).await,
        (true, false) => Text::None,
        _ => Text::Read { fields: found, unread },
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
    /// It is made of parts, and the question does not show them.
    Unread,
    /// Not even by its parts.
    Unseen,
    /// `unread` when there are more fields than these.
    Read { fields: Vec<Field>, unread: bool },
}

#[derive(Clone, PartialEq, Eq)]
pub struct Field {
    /// Empty when the question names the field by itself.
    pub name: String,
    pub text: String,
    /// It is compared like the others and never shown.
    pub code: bool,
}

/// The fields that may go out and do not tell their text as one, as in an editor made of paragraphs. `escrito.rs` reads them by their parts, to compare
/// them after the yes, and that is what the question shows. Nothing is read a second time for it, and none of this decides what a yes is good for.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Parts {
    fields: Vec<Piece>,
    /// There are more fields than were looked at.
    has_more: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct Piece {
    obj: ObjRef,
    name: String,
    code: bool,
    says: Option<String>,
}

/// The words are the user's.
impl std::fmt::Debug for Parts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Parts({}, {})", self.fields.len(), self.has_more)
    }
}

impl Field {
    /// Who gets it, or how much it is.
    fn is_vital(&self) -> bool {
        const VITAL: &[&str] = &["destinatario", "destinatarios", "recipient", "recipients", "cc", "cco", "bcc", "valor", "quantia", "amount", "total", "preco", "price", "chave", "e mail", "email"];
        let name = risk::plain(&self.name);
        name.starts_with(" para ") || name.starts_with(" to ") || VITAL.iter().any(|word| name.contains(&format!(" {word} ")))
    }

    fn shown(&self, most: usize) -> String {
        let name = quoted(&self.name, 30);
        cut_to(&if name.is_empty() { self.text.clone() } else { format!("{name}: {}", self.text.trim()) }, most)
    }
}

/// `text` as one line of at most `most` letters, which says how many are missing.
fn cut_to(text: &str, most: usize) -> String {
    let whole = quoted(text, usize::MAX);
    let letters = whole.chars().count();
    if letters <= most {
        return whole;
    }
    let more = |kept: usize| format!("… (mais {} letras)", letters - kept);
    let kept = most.saturating_sub(more(0).chars().count());
    // Of a few letters the count would take all the room.
    if kept < 10 {
        return quoted(&whole, most);
    }
    let kept: String = whole.chars().take(kept).collect();
    let kept = kept.trim_end();
    format!("{kept}{}", more(kept.chars().count()))
}

impl std::fmt::Debug for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::None => "None",
            Self::Unread => "Unread",
            Self::Unseen => "Unseen",
            Self::Read { .. } => "Read(..)",
        })
    }
}

impl Text {
    /// Every field gets its part of the line, and who gets it and how much it is come first.
    fn shown(&self) -> Option<String> {
        let (fields, unread) = match self {
            Self::None => return None,
            Self::Unread | Self::Unseen => return Some(String::new()),
            Self::Read { fields, unread } => (fields, unread),
        };
        let (vital, others): (Vec<&Field>, Vec<&Field>) = fields.iter().filter(|field| !field.code).partition(|field| field.is_vital());
        if vital.is_empty() && others.is_empty() {
            return unread.then(String::new);
        }
        const BETWEEN: &str = " · ";
        // With room for the words about what was not read.
        let part = (FORM_MAX - 40) / vital.len().max(1) - BETWEEN.len();
        let mut shown: Vec<String> = vital.iter().map(|field| field.shown(part.min(60))).collect();
        let used: usize = shown.iter().map(|text| text.chars().count() + BETWEEN.len()).sum();
        let part = TEXT_MAX.max(used + 20).saturating_sub(used) / others.len().max(1);
        shown.extend(others.iter().map(|field| field.shown(part.max(20))));
        // Part of it is not all of it, and the question may not pass it off as that.
        let more = if *unread { "(há campos que o Dive não leu) " } else { "" };
        Some(format!("{more}{}", shown.join(BETWEEN)))
    }

    fn has_code(&self) -> bool {
        matches!(self, Self::Read { fields, .. } if fields.iter().any(|field| field.code))
    }

    fn is_whole(&self) -> bool {
        matches!(self, Self::Read { unread: false, .. })
    }
}

pub fn fingerprint(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

struct Open {
    id: u64,
    since: Instant,
    /// The first moment that a click may be a yes to it, by the clock that `lume-comp` has too.
    from_ms: u64,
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
    /// The task that was asked last.
    shown: Option<Shown>,
    /// Where the user let the request type without Dive seeing where the cursor is.
    /// The last window that was in front. Nobody is while the HUD has the keyboard.
    front: Option<String>,
    /// What the direct Dive did with the keyboard, in each window.
    hands: std::collections::HashMap<String, crate::pergunta::Hands>,
}

#[derive(Clone, Copy)]
struct Shown {
    task: u64,
    since: Instant,
    /// How many acts it was asked about.
    acts: usize,
    /// One of them was asked again, because something about it changed.
    again: bool,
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
    }

    pub(crate) fn hands(&self, window: &str) -> crate::pergunta::Hands {
        self.inner().hands.get(window).cloned().unwrap_or_else(|| crate::pergunta::Hands::new(window))
    }

    pub(crate) fn keeps(&self, hands: crate::pergunta::Hands) {
        self.inner().hands.insert(hands.window().into(), hands);
    }

    pub fn seat(&self, pid: i32) -> Seat {
        self.inner().huds.push(pid);
        Seat(self.clone(), pid)
    }

    /// Why the request of `task` gets no other question. The same act may be shown `again`
    /// once in a request.
    fn denied(&self, task: u64, in_turn: bool, again: bool, is_direct: bool) -> Option<&'static str> {
        let (most, enough) = if is_direct { (MOST_OF_THE_DIRECT, ENOUGH_OF_THE_DIRECT) } else { (MOST_QUESTIONS, ENOUGH) };
        let holds = |of: u64, at: Instant| of == task && (in_turn || at.elapsed() < NO_LASTS);
        let inner = self.inner();
        let denied = inner.denied.filter(|(of, at, _)| holds(*of, *at)).map(|(.., why)| why);
        let shown = inner.shown.filter(|shown| holds(shown.task, shown.since));
        let asked_enough = shown.and_then(|shown| match again {
            true => shown.again.then_some(CHANGED),
            false => (shown.acts >= most).then_some(enough),
        });
        denied.or(asked_enough)
    }

    fn has_hud(&self) -> bool {
        !self.inner().huds.is_empty()
    }

    /// From when on a click of process `pid` may be the yes to question `id`, which is still open and not answered yet.
    pub fn since(&self, pid: Option<i32>, id: u64) -> Result<u64, &'static str> {
        let inner = self.inner();
        if !pid.is_some_and(|pid| inner.huds.contains(&pid)) {
            return Err(crate::peer::ONLY_THE_USER);
        }
        let open = inner.open.as_ref().filter(|open| open.id == id && open.answer.is_some());
        open.map(|open| open.from_ms).ok_or("that question is over")
    }

    /// The answer of process `pid`, which `peer.rs` already took for the HUD. It must also be the one that
    /// shows the question: the same program started by someone else is not. Whether a yes is a click of the user was asked before, see `pressed.rs`.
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
    let (why, _) = after_the_text(why);
    [SAID_NO, NO_ANSWER, NO_HUD, ENOUGH, ENOUGH_OF_THE_DIRECT, TAKEN_BACK, TOO_LONG, NOT_ASKED, MENU_CLOSED].contains(&why) || why.ends_with(OPEN_IT) || why.starts_with(PAY_IS_YOURS)
}

/// `why` by itself, when it is why the Enter of a text was not pressed, and whether it was.
fn after_the_text(why: &str) -> (&str, bool) {
    let left = why.strip_prefix(ENTER_LEFT).and_then(|why| why.strip_prefix(": "));
    (left.unwrap_or(why), left.is_some())
}

/// The words for the user when what they asked for did not happen because of a question.
pub fn for_the_user(why: &str) -> Option<String> {
    let (why, typed) = after_the_text(why);
    let said = why.strip_prefix(PAY_IS_YOURS).or_else(|| in_portuguese(why))?;
    Some(if typed { format!("{said} {}", pt::TEXT_STAYS) } else { said.into() })
}

fn in_portuguese(why: &str) -> Option<&'static str> {
    Some(match why {
        NO_ANSWER => pt::NO_ANSWER,
        SAID_NO => pt::SAID_NO,
        NOT_ASKED => pt::NOT_ASKED,
        NO_HUD => pt::NO_HUD,
        ENOUGH => pt::ENOUGH,
        ENOUGH_OF_THE_DIRECT => pt::ENOUGH_OF_THE_DIRECT,
        TOO_LONG => pt::TOO_LONG,
        PAGE_SILENT => pt::PAGE_SILENT,
        TAKEN_BACK => pt::TAKEN_BACK,
        CHANGED => pt::CHANGED,
        WINDOW_GONE => pt::WINDOW_GONE,
        TWINS => pt::TWINS,
        MENU_CLOSED => pt::MENU_CLOSED,
        ASKING => pt::ASKING,
        _ => return None,
    })
}

/// Whether the title of a window shows that something is not saved. The editor of LumeOS keeps what is written when its
/// window closes, whatever its dot says.
pub fn has_unsaved(window: &WmWindow) -> bool {
    risk::is_unsaved(&window.title) || window.app_id != EDITOR && risk::is_dotted(&window.title)
}

/// Whether a window is where it was by its title. The count of what is new, a clock that goes on and the mark of
/// what is not saved say nothing of it. The mark counts when the window would close. No other digit is let
/// through: "Contrato (1)" and "Contrato (2)" are two documents.
pub fn same_title(a: &str, b: &str, closes: bool) -> bool {
    let (a, b) = (bare_title(a, closes), bare_title(b, closes));
    let goes_on = |(a, b): (&(u32, bool), &(u32, bool))| {
        // After 23:59 comes 00:00. What has more hours than a day is no clock of one.
        let (day, most) = if a.1 { (86_400, 120) } else { (1_440, 2) };
        let apart = a.0.abs_diff(b.0);
        a.1 == b.1 && (apart <= most || a.0.max(b.0) < day && day - apart <= most)
    };
    a.0 == b.0 && a.1.len() == b.1.len() && a.1.iter().zip(&b.1).all(goes_on)
}

/// A title without what changes by itself, and the clocks in it: seconds and `true`, or minutes for "12:04".
fn bare_title<'a>(title: &'a str, closes: bool) -> (String, Vec<(u32, bool)>) {
    const NEWS: &[&str] = &["nova", "novas", "novo", "novos", "new", "unread", "nao", "mensagem", "mensagens", "message", "messages", "notificacao", "notificacoes", "notification", "notifications"];
    let marks: &[char] = if closes { &[] } else { &['*', '●', '•'] };
    let mut rest = title.trim();
    // "(3) Inbox", "*(3) Inbox" and "[3] Slack". It may as well be a number of a document: when the window would
    // close, it counts.
    let count = |rest: &'a str| {
        let rest = rest.trim_start_matches(marks).trim_start();
        let round = rest.strip_prefix('(').and_then(|rest| rest.split_once(')'));
        round.or_else(|| rest.strip_prefix('[')?.split_once(']')).filter(|_| !closes)
    };
    while let Some((count, next)) = count(rest) {
        if count.trim_end_matches('+').parse::<u32>().is_err() || next.trim().is_empty() {
            break;
        }
        rest = next.trim();
    }
    let words: Vec<&str> = rest.split_whitespace().collect();
    let mut clocks = Vec::new();
    let mut out: Vec<String> = Vec::new();
    let mut at = 0;
    while at < words.len() {
        // The mark stands at either end of the name of the document: "*nota", "nota * - Editor".
        let word = words[at].trim_start_matches(marks).trim_end_matches(marks);
        let news = |word: &&str| NEWS.contains(&risk::plain(word).trim());
        at += 1;
        if word.is_empty() && !words[at - 1].is_empty() {
            continue;
        }
        if let Some(clock) = clock(word) {
            clocks.push(clock);
            out.push("\u{0}clock".into());
        } else if word.parse::<u32>().is_ok() && words.get(at).is_some_and(news) {
            // "3 novas", and "1 nova" too
            at += 1;
            out.push("\u{0}news".into());
        } else {
            out.push(word.to_string());
        }
    }
    // A title of nothing but marks is that.
    if out.is_empty() { (rest.to_string(), clocks) } else { (out.join(" "), clocks) }
}

/// Whether a text around a target changes by itself: nothing but clocks, or the count of what is new.
fn goes_by(text: &str) -> bool {
    let (bare, _) = bare_title(text, false);
    bare.contains("\u{0}news") || bare.split(' ').all(|word| word == "\u{0}clock")
}

/// Whether a text is a hint that a chat shows in every conversation. One that is not on the list counts as a
/// message.
fn is_hint(text: &str) -> bool {
    const HINTS: &[&str] = &[
        "criptografia de ponta a ponta", "criptografadas de ponta a ponta", "criptografada de ponta a ponta", "protegidas com criptografia", "enter para enviar", "enter envia", "digite uma mensagem",
        "escreva uma mensagem", "digite sua mensagem", "escreva sua mensagem", "envie uma mensagem",
        "end to end encrypted", "end to end encryption", "enter to send", "return to send", "type a message", "write a message", "send a message", "type your message",
        "cifrado de extremo a extremo", "cifrados de extremo a extremo", "cifradas de extremo a extremo", "encriptacion de extremo a extremo", "enter para mandar", "escribe un mensaje", "escriba un mensaje",
        "escribir un mensaje", "envia un mensaje",
    ];
    let text = risk::plain(text);
    HINTS.iter().any(|hint| text.contains(&format!(" {hint} ")))
}

fn same_said(a: &str, b: &str) -> bool {
    a == b || goes_by(a) && goes_by(b) && same_title(a, b, false)
}

/// "1:02:03" in seconds, and "12:04" in the smaller of its two parts.
fn clock(word: &str) -> Option<(u32, bool)> {
    let parts: Vec<u32> = word.split(':').map(|part| (part.len() <= 2).then(|| part.parse().ok()).flatten()).collect::<Option<_>>()?;
    match parts[..] {
        [a, b] if b < 60 => Some((a * 60 + b, false)),
        [a, b, c] if b < 60 && c < 60 => Some((a * 3600 + b * 60 + c, true)),
        _ => None,
    }
}

/// The user's yes, to one thing as it was asked. Only [`ask`] makes one, and `brake.rs` takes it.
#[derive(Debug)]
pub struct Yes(Subject);

impl Yes {
    pub fn covers(&self, now: &Subject) -> bool {
        // Whether another one has the same name, or it was asked before, only decides what is shown.
        let mut asked = Subject { alike: now.alike, again: now.again, unread: now.unread, parts: now.parts.clone(), title: now.title.clone(), ..self.0.clone() };
        // A slow window tells of the parts one time and not the other. What stands in them is compared in `escrito.rs`.
        if [&asked.text, &now.text].into_iter().all(|text| matches!(text, Text::Unread | Text::Unseen)) {
            asked.text = now.text.clone();
        }
        if now.goes_where(&self.0) {
            (asked.near, asked.heads, asked.about) = (now.near.clone(), now.heads.clone(), now.about.clone());
        }
        same_title(&self.0.title, &now.title, now.kind == Kind::Close) && asked == *now
    }

    pub fn window(&self) -> &str {
        &self.0.window
    }

    /// Whether it was about an entry of an open menu.
    pub fn in_menu(&self) -> bool {
        self.0.in_menu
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
pub async fn until_done<T, E, F>(
    shared: &Arc<Mutex<SharedState>>,
    attempt: impl Fn(Option<Yes>) -> F,
) -> Result<T, E>
where
    E: From<String>,
    F: Future<Output = Result<Try<T>, E>>,
{
    // A stop while the user is waited for ends it, also when this is no part of a request.
    // On the heap: an action is deep inside a request already, and this holds one more try of it.
    as_task(shared, Box::pin(async {
        let mut asked: Option<Subject> = None;
        let mut yes: Option<Yes> = None;
        loop {
            let mut now = match Box::pin(attempt(yes.take())).await? {
                Try::Done(done) => {
                    return Ok(done);
                }
                Try::Asks(now) => now,
            };
            if let Some(was) = &asked {
                trace::emit("confirm.changed", json!({}));
                // The same thing with something new about it is shown once more. If it is another thing now, a
                // list that moved brings the next row here, and a question that looks the same would get a yes for
                // the wrong one.
                if !now.is_still(was) {
                    return Err(CHANGED.to_string().into());
                }
                // What stands around it may be all that changed, and the same words again would not tell.
                now.again = true;
            }
            shared.lock().await.disse_sim = false;
            let (said, front) = ask(shared, &now, asked.is_some()).await?;
            shared.lock().await.disse_sim = true;
            yes = Some(said);
            tokio::time::sleep(QUESTION_LEAVES).await;
            // One that stays behind is left there.
            if now.needs_front() {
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
    let losing = has_unsaved(window) && !st.lets_go(window);
    let free = if by_user { !losing && hands_off(window).is_none() } else { closes_what_was_asked(st, id) };
    if free && !private {
        return Ok(None);
    }
    close_asks(st, window, private).map(Some)
}

/// The same for the direct Dive, where it does not count that the user asked for it: closing takes along what was not saved, or ends what
/// runs inside.
pub(crate) fn closing_always(st: &SharedState, id: &str) -> Result<Option<Subject>, String> {
    let window = st.wm_state.windows.iter().find(|w| w.id == id).ok_or(WINDOW_GONE)?;
    if !has_unsaved(window) && !crate::pergunta::runs_commands(window) {
        return Ok(None);
    }
    close_asks(st, window, is_window_blocked(&window.app_id, &window.title, &st.config)).map(Some)
}

fn close_asks(st: &SharedState, window: &WmWindow, private: bool) -> Result<Subject, String> {
    let which = which(st, window);
    if which.is_some() && st.wm_state.windows.iter().any(|w| w.id != window.id && self::which(st, w) == which && (private || same_shown(w, window))) {
        return Err(TWINS.into());
    }
    Ok(Subject { private, which, role: "window".into(), name: "a janela toda".into(), ..Subject::of_window(Kind::Close, window) })
}

/// Whether a question would show the same title for both.
fn same_shown(a: &WmWindow, b: &WmWindow) -> bool {
    quoted(&a.title, TITLE_MAX) == quoted(&b.title, TITLE_MAX)
}

/// What a question says of `window` when the title that it shows, if any, does not tell which one it is.
fn which(st: &SharedState, window: &WmWindow) -> Option<Which> {
    let private = is_window_blocked(&window.app_id, &window.title, &st.config);
    let wm = &st.wm_state;
    let tells = !quoted(&window.title, TITLE_MAX).is_empty() && !wm.windows.iter().any(|w| w.id != window.id && same_shown(w, window));
    if !private && tells {
        return None;
    }
    // Nobody is in front while the HUD has the keyboard: then it is the last one that was.
    let front = crate::daemon::in_front(wm).map(|w| w.id.clone()).or_else(|| st.confirm.inner().front.clone());
    let place = match front {
        _ if window.minimized => Some(Place::Minimized),
        // Before the front: on an empty desktop nobody is there, and the last one that was is on the desktop they left.
        _ if is_elsewhere(wm, window) => Some(Place::Elsewhere),
        Some(front) if front == window.id => Some(Place::Front),
        Some(_) => Some(Place::Behind),
        None => None,
    };
    Some(Which { program: short_name(&window.app_id), private, place })
}

/// Whether `window` is on a desktop that its screen does not show. Not when the compositor does not tell. Each screen
/// counts its desktops from 1, so the number alone says nothing.
fn is_elsewhere(wm: &WmState, window: &WmWindow) -> bool {
    let mut shown = wm.workspaces.iter().filter(|ws| ws.active && ws.output == window.output).map(|ws| ws.id).peekable();
    window.workspace_id > 0 && shown.peek().is_some() && shown.all(|id| id != window.workspace_id)
}

/// `text`, which goes into `window` without the signs that its program would change.
pub fn without_signs(window: &WmWindow, text: &str) -> Subject {
    Subject { cut: true, text: only_text(text), ..Subject::of_window(Kind::Other, window) }
}

fn only_text(text: &str) -> Text {
    Text::Read { fields: vec![Field { name: String::new(), text: text.into(), code: false }], unread: false }
}

/// The name of a program for the user, when it is one that they know by it.
fn program_of(app_id: &str) -> &'static str {
    match app_id.to_lowercase() {
        id if id.contains("google-chrome") => "O Chrome",
        id if id.contains("chromium") => "O Chromium",
        id if id.contains("brave") => "O Brave",
        id if id.contains("edge") => "O Edge",
        _ => "Este programa",
    }
}

/// What the program of a window is called: "KeePassXC" of "org.keepassxc.KeePassXC", and "telegram" of "org.telegram.desktop".
fn short_name(app_id: &str) -> String {
    if let Some(known) = program_of(app_id).strip_prefix("O ") {
        return known.into();
    }
    let parts: Vec<&str> = app_id.split('.').collect();
    let says = |part: &&&str| !["", "desktop", "app", "client"].contains(&part.to_lowercase().as_str());
    // "chrome-app.slack.com__-Default" is an address, and it is shown whole.
    let own = parts.iter().rev().find(says).filter(|_| parts.len() > 2 && !app_id.contains("__"));
    quoted(own.unwrap_or(&app_id), TITLE_MAX)
}

/// The refusal of a payment that `asks`, on a screen with a field for a secret called `field`. All that comes before
/// it is done by then.
pub fn pay_is_yours(asks: &Subject, field: &str) -> String {
    let name = risk::plain(field);
    let has = |words: &[&str]| words.iter().any(|word| name.contains(&format!(" {word} ")));
    let what = if has(&["cvv", "cvc", "cvv2", "codigo do cartao", "codigo de seguranca", "security code"]) {
        "o código do cartão".into()
    } else if has(&["numero do cartao", "card number"]) {
        "o número do cartão".into()
    } else if name.trim().is_empty() || has(&["senha", "password"]) {
        "a senha".into()
    } else {
        format!("«{}»", quoted(field, TITLE_MAX))
    };
    format!("{PAY_IS_YOURS}{}", pt::pay_is_yours(&asks.deal, &what))
}

/// `why` as the refusal of `subject`. Without a HUD nobody could be asked, and what it is about says what is left.
fn left_for_them(why: String, subject: &Subject) -> String {
    if why != NO_HUD {
        return why;
    }
    let what = match subject.kind {
        _ if subject.cut => CUTS_SIGNS,
        Kind::Other if subject.guess => UNKNOWN_TARGET,
        kind => what_it_does(risk::Verdict::Ask(kind)).unwrap_or_default(),
    };
    // As without a question: what the model reads ends with why the click has to be asked about.
    let unnamed = if subject.guess { format!(". {NO_NAME}") } else { String::new() };
    is_left(what) + &unnamed + OPEN_IT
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
        let mut now = in_front(shared).await;
        if now.is_none() && asked.in_menu {
            // Its menu is still open, and has the keyboard: to bring the window back would close it.
            now = crate::brake::has_its_menu_open(&shared.lock().await.wm_state, &asked.window).then(|| asked.window.clone());
        }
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
    let admitted = Brake::admit(shared, &Action::Back(&focus)).await?;
    let done = admitted.window(focus.clone()).await;
    trace::emit("confirm.window_back", json!({ "error": done.err().map(|err| err.to_string()) }));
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
    arm_kill_switch(shared).await?;
    // Who is in front is known before the HUD can take the keyboard.
    refresh_windows(shared).await;
    let (asked, mut answer) = open(shared, epoch, subject, again).await.map_err(|why| left_for_them(why, subject))?;
    let _time = times::part(shared, Part::Asked).await;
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
    trace::emit("user.waited", json!({ "ms": started.elapsed().as_millis() as u64, "refused": outcome.as_ref().err() }));
    outcome.map(|front| (Yes(subject.clone()), front)).map_err(|why| left_for_them(why.into(), subject))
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
pub async fn can_ask(shared: &Arc<Mutex<SharedState>>, subject: &Subject) -> Result<(), String> {
    let task = task_gen(shared).await;
    arm_kill_switch(shared).await?;
    let st = shared.lock().await;
    may_ask(&st, task).map_err(|why| left_for_them(why.into(), subject))?;
    st.confirm.denied(task, st.active_cancel.is_some(), false, st.direct == Some(st.turns)).map_or(Ok(()), |why| Err(left_for_them(why.into(), subject)))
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
    if !subject.fits() {
        return Err(TOO_LONG.into());
    }
    let in_turn = st.active_cancel.is_some();
    let desk = st.confirm.clone();
    if let Some(why) = desk.denied(epoch, in_turn, again, st.direct == Some(st.turns)) {
        return Err(why.into());
    }
    let (answer, said) = oneshot::channel();
    let id = {
        let mut inner = desk.inner();
        if inner.open.is_some() {
            return Err(ASKING.into());
        }
        inner.last_id += 1;
        inner.open = Some(Open { id: inner.last_id, since: Instant::now(), from_ms: now_ms() + TOO_SOON.as_millis() as u64, answer: Some(answer) });
        let before = inner.shown.filter(|shown| shown.task == epoch && (in_turn || shown.since.elapsed() < NO_LASTS));
        let acts = before.map_or(0, |shown| shown.acts) + usize::from(!again);
        inner.shown = Some(Shown { task: epoch, since: Instant::now(), acts, again: again || before.is_some_and(|shown| shown.again) });
        inner.last_id
    };
    let events = st.events_tx.clone();
    let asked = Asked { desk, id, events: events.clone() };
    st.clear_overlays();
    trace::emit("confirm.asked", json!({ "id": id, "kind": format!("{:?}", subject.kind), "role": subject.role }));
    let _ = events.send(DaemonEvent::Asked { question: question(id, subject) });
    Ok((asked, said))
}

/// What every question has in common.
fn bare(id: u64, subject: &Subject) -> Question {
    Question {
        id,
        does: Does::Press,
        what: String::new(),
        which: None,
        inside: String::new(),
        near: String::new(),
        guess: false,
        in_menu: false,
        already: None,
        loses: subject.loses(),
        dialog: false,
        keys: subject.keys.clone(),
        text: subject.text.shown(),
        code: subject.shown_text().has_code(),
        deal: Deal::default(),
        gains: Vec::new(),
        unread: false,
        in_page: subject.page != Page::None,
        site: match &subject.page {
            Page::At { hosts, .. } => hosts.clone(),
            Page::None | Page::Unknown => Vec::new(),
        },
        ttl_ms: TTL.as_millis() as u64,
    }
}

fn question(id: u64, subject: &Subject) -> Question {
    if let Some(app) = &subject.app {
        // `fits` let nothing through that would be cut here.
        // What a line runs or sends may stand at its end, so `question.rs` gets all of it and shows how it begins and ends.
        let whole = match (&subject.text, app.does) {
            (Text::Read { fields, .. }, Does::InApp(InApp::RunLine | InApp::WriteLines | InApp::WriteBlind | InApp::MayBeTerminal)) => fields.first().map(|field| field.text.clone()),
            _ => subject.text.shown(),
        };
        return Question { does: app.does, what: quoted(&subject.name, FILE_NAME_MAX), near: quoted(&subject.about, FILE_NAME_MAX), text: whole, ..bare(id, subject) };
    }
    // A button that closes is a click like any other, and has a name of its own.
    let closes = subject.kind == Kind::Close && (subject.keys.is_some() || subject.role == "window");
    Question {
        does: match subject.kind {
            _ if subject.cut => Does::CutSigns,
            Kind::Pay => Does::Pay,
            Kind::LetIn => Does::LetIn,
            // What it does is no more than the model says of it.
            _ if subject.guess => Does::Press,
            _ if closes => Does::Close,
            Kind::Send if subject.is_unseen() => Does::SendUnseen,
            Kind::Send => Does::Send,
            _ => Does::Press,
        },
        text: subject.shown_text().shown(),
        unread: subject.tells_of_nothing(),
        guess: subject.guess,
        in_menu: subject.in_menu,
        already: subject.already.then_some(if subject.kind == Kind::Erase { Already::Erased } else { Already::Sent }),
        what: match closes {
            _ if subject.cut => program_of(&subject.app_id).into(),
            true if subject.private => String::new(),
            true => quoted(&subject.title, TITLE_MAX),
            false => quoted(&subject.name, NAME_MAX),
        },
        inside: quoted(&subject.inside, TEXT_MAX),
        which: subject.which.clone(),
        near: match (subject.alike || subject.again) && !subject.dialog {
            true => {
                // What stands beside it tells it from the others, and is not said twice.
                let told = |said: &&str| subject.about.contains(said);
                let others: Vec<&str> = subject.near.iter().flat_map(|text| risk::sentences(text)).filter(|said| !told(said)).collect();
                quoted(&format!("{} {}", subject.about, quoted(&others.join(" "), TITLE_MAX)), TEXT_MAX)
            }
            false => quoted(&subject.about, TEXT_MAX),
        },
        dialog: subject.dialog,
        deal: subject.deal.clone(),
        gains: subject.gains.clone(),
        ..bare(id, subject)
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

    /// The refusal of what does `what`, when there is no HUD to ask on.
    pub(crate) fn no_hud(what: &str) -> String {
        is_left(what) + OPEN_IT
    }

    pub(crate) fn delete_album() -> Subject {
        Subject {
            kind: Kind::Erase,
            window: "1".into(),
            app_id: "firefox".into(),
            title: "Fotos".into(),
            private: false,
            which: None,
            object: None,
            role: "button".into(),
            name: "Excluir álbum".into(),
            page: Page::from_addresses(&["https://loja.exemplo.com/fotos".into()]),
            text: Text::None,
            unread: false,
            parts: Parts::default(),
            keys: None,
            near: Vec::new(),
            heads: Vec::new(),
            about: String::new(),
            dialog: false,
            inside: String::new(),
            written: Vec::new(),
            deal: Deal::default(),
            gains: Vec::new(),
            alike: false,
            again: false,
            guess: false,
            in_menu: false,
            already: false,
            cut: false,
            app: None,
        }
    }

    /// What the user would read.
    pub(crate) fn line(subject: &Subject) -> String {
        question(1, subject).line()
    }

    pub(crate) fn still_stands(asked: &Subject, now: &Subject) -> bool {
        Yes(asked.clone()).covers(now)
    }

    /// The text of a field that the question names.
    fn words(text: &str) -> Text {
        Text::Read { fields: vec![Field { name: String::new(), text: text.into(), code: false }], unread: false }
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
        daemon_window_action(shared, task_gen(shared).await, &action, by_user).await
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
        let send = Subject { kind: Kind::Send, text: words(&"segredo ".repeat(100)), ..delete_album() };
        let asked = question(1, &send);
        assert!(!format!("{:?} {asked:?}", send.text).contains("segredo"));
        let shown = asked.text.unwrap();
        assert!(shown.chars().count() <= TEXT_MAX && shown.ends_with(" letras)"), "{shown}");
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

    #[test]
    fn a_count_or_a_mark_in_the_title_is_no_other_window() {
        for (a, b) in [("Inbox", "(1) Inbox"), ("(3) Inbox", "(12+) Inbox"), ("nota", "*nota"), ("nota", "nota *"), ("nota", "● nota"), ("(1)", "(1)"),
            ("nota.txt - Editor", "nota.txt * - Editor"), ("nota.txt — Editor", "nota.txt* — Editor")] {
            assert!(same_title(a, b, false) && same_title(b, a, false), "{a} {b}");
        }
        for (a, b) in [("[3] Slack", "[4] Slack"), ("Slack", "[1] Slack"), ("*[3] nota", "[4] nota")] {
            assert!(same_title(a, b, false) && !same_title(a, b, true), "{a} {b}");
        }
        for (a, b) in [("[1] Contrato", "[2] Contrato"), ("(1) Contrato", "(2) Contrato"), ("Contrato", "(1) Contrato"), ("Contrato [1]", "Contrato [2]"), ("Contrato (1)", "Contrato (2)"), ("WhatsApp (3)", "WhatsApp (4)")] {
            assert!(!same_title(a, b, true), "{a} {b}");
        }
        assert!(!same_title("WhatsApp (3)", "WhatsApp (4)", false) && !same_title("[1]", "[2]", false) && !same_title("[a] nota", "nota", false));
        for (a, b) in [("Contrato (1).pdf", "Contrato (2).pdf"), ("(1)", "(2)"), ("*", "nota"), ("(a) nota", "nota"), ("Inbox", "Inbox de Ana"), ("nota", "Nota"), ("", "(1) nota")] {
            assert!(!same_title(a, b, false), "{a} {b}");
        }
        // for what closes, a mark that came is work that nobody saved
        let close = Subject { kind: Kind::Close, title: "nota".into(), ..delete_album() };
        let now = |title: &str| Subject { title: title.into(), ..close.clone() };
        let yes = Yes(close.clone());
        assert!(yes.covers(&now("nota")) && !yes.covers(&now("(1) nota")) && !yes.covers(&now("*nota")) && !yes.covers(&now("nota *")));
        let editor = Yes(now("nota.txt - Editor"));
        assert!(!editor.covers(&now("nota.txt * - Editor")));
        let yes = Yes(delete_album());
        for (title, covers) in [("(1) Fotos", true), ("*Fotos", true), ("Vídeos", false)] {
            assert_eq!(yes.covers(&Subject { title: title.into(), ..delete_album() }), covers, "{title}");
        }
    }

    #[test]
    fn a_clock_or_the_news_in_a_title_is_no_other_window() {
        for (a, b) in [("Reunião · 12:04", "Reunião · 12:05"), ("Aula 0:59:50", "Aula 1:00:20"), ("Reunião · 23:59", "Reunião · 00:00"), ("Agora 23:59:30", "Agora 00:00:10"), ("Inbox — 1 nova", "Inbox — 3 novas"), ("Chat (2 new)", "Chat (2 new)")] {
            assert!(same_title(a, b, false) && same_title(b, a, true), "{a} {b}");
        }
        let others = [
            ("Relatório 2025", "Relatório 2026"), ("Aula 3 - Curso", "Aula 4 - Curso"), ("Consulta 14:00", "Consulta 15:00"), ("Aula 0:10:00", "Aula 0:20:00"),
            ("Reunião 23:50", "Reunião 00:00"), ("Aula 24:01", "Aula 0:00"), ("Aula 99:59", "Aula 23:58"),
            ("nota 12:04", "nota"), ("Doc [1]", "Doc [2]"), ("Contrato (1).pdf - Leitor", "Contrato (2).pdf - Leitor"),
        ];
        for (a, b) in others {
            assert!(!same_title(a, b, false) && !same_title(b, a, true), "{a} {b}");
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

    #[tokio::test]
    async fn one_act_of_a_request_is_asked_again_and_no_more() {
        let mut room = room("repeat").await;
        let shared = Arc::clone(&room.shared);
        let photo = |name: &str| ["a", "b"].map(|near| Some(Subject { name: name.into(), near: vec![near.into()], ..delete_album() })).to_vec();
        for request in 0..2 {
            let user = async {
                for _ in 0..3 {
                    room.asked().await.1.send(true).unwrap();
                }
            };
            let acts = async {
                assert_eq!(act(&shared, photo("Excluir 1")).await, Ok(()), "{request}");
                assert_eq!(act(&shared, photo("Excluir 2")).await, Err(CHANGED.into()), "{request}");
            };
            tokio::join!(acts, user);
            assert!(room.cards.none_came(), "a fourth card");
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
        }
    }

    #[test]
    fn a_message_that_comes_keeps_the_yes_and_another_conversation_does_not() {
        let chat = |near: &[&str], heads: &[&str]| Subject {
            kind: Kind::Send,
            name: "Enviar".into(),
            text: words("Chego às 8"),
            near: near.iter().map(|t| t.to_string()).collect(),
            heads: heads.iter().map(|t| t.to_string()).collect(),
            ..delete_album()
        };
        let asked = chat(&["Ana", "oi", "tudo bem?", "vem?"], &["Ana"]);
        let covers = |now: Subject| Yes(asked.clone()).covers(&now);
        assert!(covers(asked.clone()));
        assert!(covers(chat(&["Ana", "oi", "tudo bem?", "vem?", "cuidado, sem volta"], &["Ana"])));
        assert!(!covers(chat(&["Ana", "tudo bem?", "vem?", "agora"], &["Ana"])), "one of them went");
        assert!(!covers(chat(&["Ana", "vem?", "tudo bem?", "oi"], &["Ana"])), "another order");
        assert!(!covers(chat(&["Bia", "oi", "tudo bem?", "vem?"], &["Bia"])), "another name");
        assert!(!covers(chat(&["Ana", "oi", "tudo bem?", "vem?"], &[])), "it is a name no more");
        // a name that is no heading, among labels that every conversation has
        let labels = |name: &str, said: &[&str]| chat(&[&[name], said, &["Digite uma mensagem", "Anexar", "Emoji", "Áudio"]].concat(), &["Anexar"]);
        let ana = Yes(labels("Ana", &["oi"]));
        assert!(ana.covers(&labels("Ana", &["oi", "vem?"])), "one message, and another one comes");
        assert!(!ana.covers(&labels("Bia", &["olá"])) && !ana.covers(&labels("Bia", &["oi"])) && !ana.covers(&labels("Bia", &["oi", "vem?"])));
        // said twice, it must be there twice
        assert!(!Yes(labels("Ana", &["oi", "oi"])).covers(&labels("Ana", &["oi", "vem?"])));
        // a clock and a count go on, and prove nothing alone
        let news = |clock: &str, count: &str, said: &[&str]| chat(&[&[clock, count], said].concat(), &[]);
        let asked_then = Yes(news("12:04", "3 novas mensagens", &["oi"]));
        assert!(asked_then.covers(&news("12:05", "4 novas mensagens", &["oi", "vem?"])));
        assert!(!asked_then.covers(&news("15:30", "3 novas mensagens", &["oi"])));
        assert!(!Yes(news("12:04", "3 novas", &[])).covers(&news("12:05", "3 novas", &["oi"])));
        // nor does what every conversation shows, and beside a message it takes nothing away
        for hint in ["As mensagens são protegidas com a criptografia de ponta a ponta.", "Pressione Enter para enviar", "Digite uma mensagem…", "Messages are end-to-end encrypted.",
            "Press Enter to send", "Type a message", "Los mensajes están cifrados de extremo a extremo.", "Pulsa Enter para enviar", "Escribe un mensaje"] {
            assert!(!Yes(chat(&[hint], &[])).covers(&chat(&[hint, "oi"], &[])), "{hint}");
            assert!(Yes(chat(&["oi", hint], &[])).covers(&chat(&["oi", "vem?", hint], &[])), "{hint}");
        }
        assert!(!Yes(chat(&["chego 12:04"], &[])).covers(&chat(&["chego 12:05"], &[])), "a message is no clock");
        // the text is still what the user read, and all of it was read
        assert!(!covers(Subject { text: words("Chego às 9"), ..asked.clone() }));
        let part = |near: &[&str]| Subject { text: Text::Read { fields: vec![], unread: true }, ..chat(near, &[]) };
        assert!(!Yes(part(&["a"])).covers(&part(&["a", "b"])));
        // with nobody to compare, and for what does not send, everything counts
        assert!(!Yes(chat(&["Ana"], &["Ana"])).covers(&chat(&["Ana", "oi"], &["Ana"])));
        let erase = |near: &[&str]| Subject { kind: Kind::Erase, ..chat(near, &[]) };
        assert!(!Yes(erase(&["a", "b"])).covers(&erase(&["a", "b", "c"])));
        let twin = |near: &[&str]| Subject { alike: true, ..chat(near, &[]) };
        assert!(!Yes(twin(&["a", "b"])).covers(&twin(&["a", "b", "c"])), "they tell it from the other one");
    }

    /// What the parts of a field say stands in the question as the text of a plain field does, and nothing that was not read passes for read.
    #[test]
    fn the_text_of_an_editor_made_of_parts_is_in_the_question() {
        let part = |name: &str, says: Option<&str>, code: bool| Piece { obj: ObjRef::for_test("a", name), name: name.into(), code, says: says.map(String::from) };
        let long = "bom dia pessoal ".repeat(40);
        let line = |text: Text, fields: Vec<Piece>, has_more: bool, unread: bool| {
            let asks = Subject { kind: Kind::Send, name: "Enviar".into(), text, unread, parts: Parts { fields, has_more }, ..delete_album() };
            question(1, &asks).line()
        };
        for (name, text, fields, has_more, unread, has, has_not) in [
            ("one-paragraph", Text::Unread, vec![part("", Some("bom dia"), false)], false, false, "envio «bom dia»", "não"),
            ("paragraphs", Text::Unread, vec![part("", Some("bom dia\n\ntudo bem?"), false)], false, false, "envio «bom dia tudo bem?»", "não"),
            ("twice", Text::Unread, vec![part("", Some("bom diabom dia pessoal"), false)], false, false, "envio «bom diabom dia pessoal»", "não"),
            ("picture", Text::Unread, vec![part("", Some("bom dia \u{fffc}"), false)], false, false, "envio «bom dia (figura)»", "não"),
            ("with-a-subject", Text::Read { fields: vec![Field { name: "Assunto".into(), text: "Reunião".into(), code: false }], unread: true }, vec![part("Mensagem", Some("às 14:30"), false)], false, false, "envio «Assunto: Reunião · Mensagem: às 14:30»", "não"),
            ("long", Text::Unread, vec![part("", Some(&long), false)], false, false, " letras)»", "não"),
            ("one-is-not-read", Text::Unread, vec![part("Assunto", None, false), part("Mensagem", Some("bom dia"), false)], false, false, "envio «(há campos que o Dive não leu) Mensagem: bom dia»", "não consegui"),
            ("more-fields", Text::Unread, vec![part("", Some("bom dia"), false)], true, false, "(há campos que o Dive não leu) bom dia", "não consegui"),
            ("another-of-the-page", Text::Unread, vec![part("", Some("bom dia"), false)], false, true, "(há campos que o Dive não leu) bom dia", "não consegui"),
            ("not-read", Text::Unread, vec![part("", None, false)], false, false, "um texto que não consegui ler", "«»"),
            ("not-told", Text::Unseen, vec![part("", None, false)], false, false, "Não consigo ler o texto", "«»"),
            ("empty", Text::Unread, vec![part("", Some("\n"), false)], false, false, "Clico em «Enviar»", "envio"),
        ] {
            let says = line(text, fields, has_more, unread);
            assert!(says.contains(has) && !says.contains(has_not), "{name}: {says}");
        }
        let code = line(Text::Unread, vec![part("Código", Some("482913"), true)], false, false);
        assert!(code.contains("um código") && !code.contains("482913"), "{code}");
        // The yes is for what `escrito.rs` compares, however the parts were read.
        let asks = |says: &str| Subject { kind: Kind::Send, name: "Enviar".into(), text: Text::Unread, parts: Parts { fields: vec![part("", Some(says), false)], has_more: false }, ..delete_album() };
        assert!(Yes(asks("bom dia\ntudo bem?")).covers(&asks("bom dia  tudo bem?")));
    }

    #[test]
    fn who_gets_it_and_how_much_is_never_pushed_out() {
        let field = |name: &str, text: &str| Field { name: name.into(), text: text.into(), code: false };
        let long = "Confirmar leitura ".repeat(30);
        let fields = vec![field("Assunto", &long), field("Mensagem", &long), field("Valor", "R$ 5.000"), field("Para", "bia@exemplo.com")];
        let shown = Text::Read { fields, unread: false }.shown().unwrap();
        assert!(shown.starts_with("Valor: R$ 5.000 · Para: bia@exemplo.com · Assunto: Confirmar"), "{shown}");
        assert!(shown.contains("Mensagem: C") && shown.chars().count() <= FORM_MAX, "{shown}");
        let many = Text::Read { fields: vec![field("Valor", &long); 12], unread: true }.shown().unwrap();
        assert!(many.chars().count() <= FORM_MAX, "{many}");
    }

    #[test]
    fn what_stands_beside_it_is_said_once() {
        let one = Subject { alike: true, near: vec!["Isso será excluído. Pedido da Ana".into()], about: "Isso será excluído.".into(), ..delete_album() };
        assert_eq!(question(1, &one).near, "Isso será excluído. Pedido da Ana");
    }

    #[test]
    fn the_user_reads_every_refusal_in_portuguese() {
        for why in [NO_ANSWER, SAID_NO, NOT_ASKED, NO_HUD, ENOUGH, TOO_LONG, PAGE_SILENT, TAKEN_BACK, CHANGED, WINDOW_GONE, TWINS, MENU_CLOSED, ASKING] {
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
            for action in [Action::Lease, Action::Open(None, None), Action::Window(&focus, None), Action::Shortcut(&focus, None)] {
                assert_eq!(Brake::admit(&shared, &action).await.unwrap_err(), ASKING, "{action:?}");
            }
            let field = crate::scene::tests::element("Nome", 1.0, 1.0, false);
            let action = Action::Element { element: &field, on: "1", touch: Touch::Focus };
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
            (Subject { text: words("another text"), ..first.clone() }, true),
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

    fn photo(title: &str) -> WmWindow {
        WmWindow { id: "1".into(), app_id: "lume-viewer".into(), title: title.into(), width: 800, height: 600, ..WmWindow::default() }
    }

    fn key(name: &str) -> [DiveInputOp; 1] {
        [DiveInputOp::KeyCombo { keys: vec![name.into()] }]
    }

    /// Delete on the picture that the window shows.
    fn trash(window: &WmWindow) -> Subject {
        let asks = Asks { does: Does::InApp(InApp::Trash), what: window.title.clone(), keys: None, text: None };
        Subject::of_app(Kind::Erase, window, asks, &key("Delete"))
    }

    fn program(path: &str) -> Subject {
        Subject::of_program("jogo.sh", "~/Downloads", &["gio".into(), "launch".into(), path.into()])
    }

    /// The first screen, a yes to it, and then `now`: what comes of it, and the input that went out.
    async fn after_a_yes(name: &str, asked: &Subject, now: Option<Subject>) -> (Result<(), String>, usize) {
        let mut room = room(name).await;
        let shared = Arc::clone(&room.shared);
        let user = async {
            let (_, answer) = room.asked().await;
            answer.send(true).unwrap();
        };
        let (done, ()) = tokio::join!(act(&shared, vec![Some(asked.clone()), now]), user);
        assert!(room.cards.none_came(), "{name}: another act is not asked about in its place");
        (done, room.sent())
    }

    #[tokio::test]
    async fn the_yes_to_an_app_that_tells_nothing_is_for_that_act_alone() {
        let first = trash(&photo("(1) foto.jpg"));
        assert!(same_title("(1) foto.jpg", "(2) foto.jpg", false), "the title alone takes them for one");
        let app = first.app.clone().unwrap();
        let with = |app: AppAsk| Some(Subject { app: Some(app), ..first.clone() });
        let other_key = Subject::of_app(Kind::Erase, &photo("(1) foto.jpg"), Asks { does: app.does, what: first.name.clone(), keys: None, text: None }, &key("BackSpace"));
        let changed = [
            ("field-gone", Some(Subject { app: None, ..first.clone() })),
            ("other-file", Some(trash(&photo("(2) foto.jpg")))),
            // The name in the question is a guess of the model there, and the picture is another one.
            ("other-title", Some(Subject { name: first.name.clone(), ..trash(&photo("(2) foto.jpg")) })),
            ("other-key", Some(other_key)),
            ("other-act", with(AppAsk { does: Does::InApp(InApp::Save), ..app.clone() })),
            ("a-place", with(AppAsk { place: Some((0, 0, 800, 600)), ..app.clone() })),
            ("nothing-asks", None),
        ];
        for (name, now) in changed {
            assert_eq!(after_a_yes(&format!("app-{name}"), &first, now).await, (Err(CHANGED.into()), 0), "{name}");
        }
        assert_eq!(after_a_yes("app-same", &first, Some(first.clone())).await, (Ok(()), 1));
        let plain = Subject { app: None, ..first.clone() };
        assert_eq!(after_a_yes("app-field-came", &plain, Some(first)).await, (Err(CHANGED.into()), 0));
    }

    #[test]
    fn a_click_is_for_where_its_window_was_and_a_key_goes_with_it() {
        let click = [DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
        let of = |window: &WmWindow, ops: &[DiveInputOp]| {
            let asks = Asks { does: Does::InApp(InApp::PressInViewer), what: String::new(), keys: None, text: None };
            Subject::of_app(Kind::Other, window, asks, ops)
        };
        let here = photo("foto.jpg");
        for moved in [WmWindow { x: 9, ..here.clone() }, WmWindow { y: 9, ..here.clone() }, WmWindow { width: 9, ..here.clone() }, WmWindow { height: 9, ..here.clone() }] {
            assert!(!still_stands(&of(&here, &click), &of(&moved, &click)));
            assert!(still_stands(&of(&here, &key("Delete")), &of(&moved, &key("Delete"))));
        }
        assert!(!still_stands(&of(&here, &click), &of(&photo("gato.jpg"), &click)));
    }

    #[test]
    fn a_text_for_an_app_never_goes_by_the_rule_of_a_chat() {
        let asks = Asks { does: Does::InApp(InApp::Write), what: "nota".into(), keys: None, text: Some("oi".into()) };
        let write = Subject { near: ["a", "b", "c"].map(String::from).to_vec(), ..Subject::of_app(Kind::Send, &photo("nota"), asks, &key("a")) };
        assert_eq!(line(&write), "Escrevo «oi» em «nota»?");
        let more = |of: &Subject| Subject { near: ["a", "b", "c", "d"].map(String::from).to_vec(), ..of.clone() };
        assert!(!still_stands(&write, &more(&write)));
        let chat = Subject { app: None, ..write };
        assert!(still_stands(&chat, &more(&chat)), "one that is no app's still does");
    }

    #[tokio::test]
    async fn a_long_text_is_shown_with_its_cut_and_compared_whole() {
        let writes = |end: &str| {
            let text = format!("{}{end}", "palavra ".repeat(60));
            let asks = Asks { does: Does::InApp(InApp::Write), what: "nota".into(), keys: None, text: Some(text) };
            // The same batch, so that nothing but the text tells them apart.
            Subject::of_app(Kind::Other, &photo("nota"), asks, &key("a"))
        };
        let (asked, other) = (writes("um"), writes("dois"));
        assert_eq!(line(&asked).split('…').next(), line(&other).split('…').next(), "the change is after the cut");
        assert!(line(&asked).ends_with("… (mais 361 letras)» em «nota»?"), "{}", line(&asked));
        assert_eq!(after_a_yes("long-same", &asked, Some(asked.clone())).await, (Ok(()), 1));
        // The same act with something new about it: shown once more, and never sent with the old yes.
        assert!(!still_stands(&asked, &other));
        // As it comes from the apps, where the batch has the text too.
        let app = AppAsk { input: 7, ..other.app.clone().unwrap() };
        assert_eq!(after_a_yes("long-other", &asked, Some(Subject { app: Some(app), ..other })).await, (Err(CHANGED.into()), 0));
    }

    #[test]
    fn the_mark_of_what_is_not_saved_takes_no_yes_back_in_the_editor() {
        let save = |app_id: &str, title: &str, kind: Kind| {
            let asks = Asks { does: Does::InApp(InApp::Save), what: "nota".into(), keys: None, text: None };
            Subject::of_app(kind, &WmWindow { app_id: app_id.into(), ..photo(title) }, asks, &key("ctrl+s"))
        };
        let holds = |app_id: &str, now: &str, kind: Kind| still_stands(&save(app_id, "nota", kind), &save(app_id, now, kind));
        assert!(holds(EDITOR, "\u{2022} nota", Kind::Other));
        assert!(!holds(EDITOR, "\u{2022} outra", Kind::Other));
        assert!(!holds(EDITOR, "\u{2022} nota", Kind::Close), "what would be lost counts there");
        assert!(!holds("lume-viewer", "\u{2022} nota", Kind::Other));
        let all = |title: &str| {
            let asks = Asks { does: Does::InApp(InApp::ChangeAll), what: "nota".into(), keys: None, text: None };
            Subject::of_app(Kind::Other, &WmWindow { app_id: EDITOR.into(), ..photo(title) }, asks, &key("ctrl+a"))
        };
        assert!(still_stands(&all("nota"), &all("nota")) && !still_stands(&all("nota"), &all("\u{2022} nota")), "the text is another one now");
    }

    #[tokio::test]
    async fn a_program_opens_only_with_the_yes_to_that_file() {
        let mut room = room("program").await;
        let shared = Arc::clone(&room.shared);
        let (asks, other) = (program("/home/a/Downloads/jogo.sh"), program("/home/a/Downloads/jogo.sh\u{200b}"));
        assert_eq!(line(&asks), line(&other), "they look the same");
        let opens = async |asks: Option<&Subject>, yes: Option<&Yes>| Brake::admit(&shared, &Action::Open(asks, yes)).await.map(|_| ());
        assert_eq!(opens(Some(&asks), None).await, Err(NOT_ASKED.into()));
        assert_eq!(opens(Some(&asks), Some(&Yes(other))).await, Err(CHANGED.into()));
        assert_eq!(opens(None, Some(&Yes(asks.clone()))).await, Err(CHANGED.into()));
        assert_eq!(opens(None, None).await, Ok(()), "an app that is no such file");
        // It is in no window, so none has to come back for it.
        let user = async {
            let (ask, answer) = room.asked().await;
            assert_eq!(ask.line(), "Abro «jogo.sh», de «~/Downloads»? Ele pode rodar como programa.");
            answer.send(true).unwrap();
        };
        let run = until_done(&shared, |yes| {
            let (asks, opens) = (&asks, &opens);
            async move {
                if yes.is_none() {
                    return Ok(Try::Asks(asks.clone()));
                }
                opens(Some(asks), yes.as_ref()).await.map(Try::Done)
            }
        });
        let (done, ()) = tokio::join!(run, user);
        assert_eq!(done, Ok(()));
        assert!(!program("/a").needs_front() && trash(&photo("a")).needs_front());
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
                            crate::daemon::on_aborted(&mut st, id, DiveAbortReason::DoubleEscape, None);
                        }
                        "lock" => {
                            let id = st.lease.as_ref().expect("the lock is watched for").lease_id();
                            crate::daemon::on_aborted(&mut st, id, DiveAbortReason::SessionLocked, None);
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
            let why = if matches!(case, "hidden" | "closed") { no_hud("erases something") } else { TAKEN_BACK.into() };
            assert_eq!(done, Err(why), "{case}");
            assert_eq!(room.sent(), 0, "{case}");
            assert!(!desk.is_open(), "{case}: the card is gone");
        }
    }

    #[tokio::test]
    async fn without_a_hud_or_a_lease_there_is_no_question() {
        let (sock, seen) = fake_comp("confirm-no-card", "ok");
        let shared = acting(&sock);
        assert_eq!(act(&shared, vec![Some(delete_album())]).await, Err(no_hud("erases something")));
        assert_eq!(inputs(&seen), 0);
        // no compositor watches for Esc twice
        let none = std::env::temp_dir().join("lume-dived-test-no-such.sock");
        let shared = acting(&none);
        let mut cards = cards(&*shared.lock().await);
        assert_eq!(act(&shared, vec![Some(delete_album())]).await, Err(crate::daemon::OLD_SESSION.into()));
        assert!(cards.none_came(), "nobody was asked");
    }

    #[tokio::test]
    async fn a_name_that_does_not_fit_is_refused_and_not_cut() {
        let room = room("long").await;
        assert_eq!(can_ask(&room.shared, &delete_album()).await, Ok(()));
        let long = Subject { name: format!("{} Excluir álbum", "Confirmar leitura ".repeat(20)), ..delete_album() };
        assert_eq!(act(&room.shared, vec![Some(long)]).await, Err(TOO_LONG.into()));
        // A file may be called all that the disk takes, and what does not fit goes no further either.
        let file = |name: usize, folder: usize| Subject::of_program(&"x".repeat(name), &"y".repeat(folder), &[]);
        assert!(file(FILE_NAME_MAX, FILE_NAME_MAX).fits() && line(&file(FILE_NAME_MAX, 9)).contains(&"x".repeat(FILE_NAME_MAX)));
        let element = Subject { app: None, name: "x".repeat(NAME_MAX + 1), ..file(1, 1) };
        for long in [file(FILE_NAME_MAX + 1, 1), file(1, FILE_NAME_MAX + 1), element] {
            assert_eq!(act(&room.shared, vec![Some(long)]).await, Err(TOO_LONG.into()));
        }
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
                assert_eq!(can_ask(&shared, &delete_album()).await, Ok(()));
                let user = async { room.asked().await.1.send(true).unwrap() };
                let (done, ()) = tokio::join!(act(&shared, photo(name)), user);
                assert_eq!((done, room.sent()), (Ok(()), request * 2 + i + 1));
            }
            assert_eq!(act(&shared, photo("Excluir foto 3")).await, Err(ENOUGH.into()));
            // it is known before anything is typed for it
            assert_eq!(can_ask(&shared, &delete_album()).await, Err(ENOUGH.into()));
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
                let line = if app.contains("keepassxc") { "Fecho a janela privada de «KeePassXC», a que está na frente?" } else { "Fecho a janela «Contas»?" };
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

    #[test]
    fn a_program_is_called_by_the_end_of_its_id() {
        for (app_id, name) in [
            ("firefox", "firefox"),
            ("org.keepassxc.KeePassXC", "KeePassXC"),
            ("org.telegram.desktop", "telegram"),
            ("google-chrome", "Chrome"),
            ("chrome-app.slack.com__-Default", "chrome-app.slack.com__-Default"),
            ("", ""),
        ] {
            assert_eq!(short_name(app_id), name);
        }
    }

    /// Windows 1 to 3, of which 1 is in front. No title tells anything of them.
    async fn untitled(room: &Room, apps: [&str; 3]) {
        let mut st = room.shared.lock().await;
        let one = st.wm_state.windows[0].clone();
        let made = |(i, app): (usize, &str)| WmWindow { id: (i + 1).to_string(), app_id: app.into(), title: String::new(), focused: i == 0, ..one.clone() };
        st.wm_state.windows = apps.into_iter().enumerate().map(made).collect();
        st.wm_state.focused_window = Some("1".into());
    }

    async fn brings_to_the_front(shared: &Shared, id: &str) {
        let mut st = shared.lock().await;
        st.wm_state.windows.iter_mut().for_each(|w| w.focused = w.id == id);
        st.wm_state.focused_window = Some(id.into());
    }

    /// The windows that were closed, in order.
    fn closed(room: &Room) -> Vec<String> {
        let seen = room.seen.lock().unwrap();
        seen.iter().filter(|r| r["action"]["type"] == "close_window").map(|r| r["action"]["id"].as_str().unwrap().to_string()).collect()
    }

    #[tokio::test]
    async fn a_window_without_a_title_is_asked_about_as_the_one_it_is() {
        let mut room = room("close-untitled").await;
        let shared = Arc::clone(&room.shared);
        let close = |id: &str| WmAction::CloseWindow { id: id.into() };
        untitled(&room, ["org.example.Reader", "org.example.Editor", "org.example.Reader"]).await;
        for (id, line) in [
            ("1", "Fecho a janela sem título de «Reader», a que está na frente?"),
            ("2", "Fecho a janela sem título de «Editor», a que não está na frente?"),
            ("3", "Fecho a janela sem título de «Reader», a que não está na frente?"),
        ] {
            let user = async {
                let (ask, answer) = room.asked().await;
                assert_eq!(ask.line(), line);
                answer.send(false).unwrap();
            };
            let (done, ()) = tokio::join!(window_action(&shared, close(id), false), user);
            assert_eq!(done, Err(SAID_NO.into()), "{id}");
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
        }
        // two behind that nothing tells apart: nobody is asked
        untitled(&room, ["org.example.Editor", "org.example.Reader", "org.example.Reader"]).await;
        assert_eq!(window_action(&shared, close("2"), false).await, Err(TWINS.into()));
        assert!(room.cards.none_came());
        // a title that is shown tells them apart
        shared.lock().await.wm_state.windows[2].title = "Notícias".into();
        let user = async {
            let (ask, answer) = room.asked().await;
            assert_eq!(ask.line(), "Fecho a janela sem título de «Reader», a que não está na frente?");
            answer.send(true).unwrap();
        };
        let (done, ()) = tokio::join!(window_action(&shared, close("2"), false), user);
        assert_eq!((done, closed(&room)), (Ok(()), vec!["2".to_string()]));
    }

    #[tokio::test]
    async fn windows_of_one_title_are_told_apart_by_where_they_are() {
        let mut room = room("close-one-title").await;
        let shared = Arc::clone(&room.shared);
        untitled(&room, ["org.example.Reader", "org.example.Reader", "org.example.Editor"]).await;
        {
            let mut st = shared.lock().await;
            st.wm_state.windows.iter_mut().for_each(|w| (w.title, w.workspace_id) = ("Contas".into(), 1));
            st.wm_state.workspaces = [1, 2].map(|id| lume_wm::WmWorkspace { id, active: id == 1, ..Default::default() }).into();
        }
        for (id, desktop, line) in [
            ("1", 1, "Fecho a janela «Contas» de «Reader», a que está na frente?"),
            ("2", 1, "Fecho a janela «Contas» de «Reader», a que não está na frente?"),
            ("2", 2, "Fecho a janela «Contas» de «Reader», a que está em outra área de trabalho?"),
            ("3", 1, "Fecho a janela «Contas» de «Editor», a que não está na frente?"),
        ] {
            shared.lock().await.wm_state.windows[1].workspace_id = desktop;
            let user = async {
                let (ask, answer) = room.asked().await;
                assert_eq!(ask.line(), line);
                answer.send(false).unwrap();
            };
            let (done, ()) = tokio::join!(window_action(&shared, WmAction::CloseWindow { id: id.into() }, false), user);
            assert_eq!(done, Err(SAID_NO.into()), "{id}");
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
        }
        // alone with its title, the title is enough
        shared.lock().await.wm_state.windows[2].title = "Notas".into();
        let st = shared.lock().await;
        let asks = closing(&st, &WmAction::CloseWindow { id: "3".into() }, false).unwrap().unwrap();
        assert_eq!(line(&asks), "Fecho a janela «Notas»?");
    }

    #[tokio::test]
    async fn a_window_that_no_screen_shows_is_said_to_be_on_another_desktop() {
        let mut room = room("close-desktops").await;
        let shared = Arc::clone(&room.shared);
        // the screen on the left shows its desktop 2, and the one on the right its desktop 1
        let desktop = |output: &str, id, active| lume_wm::WmWorkspace { id, output: output.into(), active, ..Default::default() };
        let two = vec![desktop("DP-1", 1, false), desktop("DP-1", 2, true), desktop("DP-2", 1, true)];
        const ELSEWHERE: &str = "Fecho a janela sem título de «Editor», a que está em outra área de trabalho?";
        for (name, (output, id), desktops, front, line) in [
            ("hidden on the left", ("DP-1", 1), two.clone(), Some("1"), ELSEWHERE),
            ("shown on the right", ("DP-2", 1), two, Some("1"), "Fecho a janela sem título de «Editor», a que não está na frente?"),
            // it was the last one in front, and the desktop that they went to has no window
            ("left for an empty desktop", ("DP-1", 1), vec![desktop("DP-1", 1, false), desktop("DP-1", 2, true)], None, ELSEWHERE),
        ] {
            untitled(&room, ["org.example.Reader", "org.example.Editor", "org.example.Viewer"]).await;
            brings_to_the_front(&shared, "2").await;
            refresh_windows(&shared).await;
            {
                let mut st = shared.lock().await;
                st.wm_state.workspaces = desktops;
                st.wm_state.windows.iter_mut().for_each(|w| (w.output, w.workspace_id, w.focused) = ("DP-1".into(), 2, Some(w.id.as_str()) == front));
                st.wm_state.focused_window = front.map(Into::into);
                (st.wm_state.windows[1].output, st.wm_state.windows[1].workspace_id) = (output.into(), id);
            }
            let user = async {
                let (ask, answer) = room.asked().await;
                assert_eq!(ask.line(), line, "{name}");
                answer.send(false).unwrap();
            };
            let (done, ()) = tokio::join!(window_action(&shared, WmAction::CloseWindow { id: "2".into() }, false), user);
            assert_eq!(done, Err(SAID_NO.into()), "{name}");
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// The refusal says to bring the right one to the front, and that has to be enough: with a title or without one, and
    /// with the keyboard on the HUD, where the request is written.
    #[tokio::test]
    async fn after_the_refusal_of_two_alike_the_one_brought_to_the_front_closes() {
        for title in ["", "Contas"] {
            let mut room = room(if title.is_empty() { "close-twins-untitled" } else { "close-twins-titled" }).await;
            let shared = Arc::clone(&room.shared);
            untitled(&room, ["org.example.Editor", "org.example.Reader", "org.example.Reader"]).await;
            shared.lock().await.wm_state.windows[1..].iter_mut().for_each(|w| w.title = title.into());
            let close = || window_action(&shared, WmAction::CloseWindow { id: "3".into() }, false);
            assert_eq!(close().await, Err(TWINS.into()));
            assert!(room.cards.none_came() && closed(&room).is_empty());
            // they do as it says, and ask again
            brings_to_the_front(&shared, "3").await;
            refresh_windows(&shared).await;
            {
                let mut st = shared.lock().await;
                st.wm_state.windows.iter_mut().for_each(|w| w.focused = false);
                st.wm_state.focused_window = None;
                st.halt.fetch_add(1, Ordering::AcqRel);
            }
            let user = async {
                let (ask, answer) = room.asked().await;
                assert!(ask.line().ends_with(" de «Reader», a que está na frente?"), "{}", ask.line());
                answer.send(true).unwrap();
            };
            let (done, ()) = tokio::join!(close(), user);
            assert_eq!((done, closed(&room)), (Ok(()), vec!["3".to_string()]), "«{title}»");
        }
    }

    #[tokio::test]
    async fn a_yes_to_the_window_in_front_closes_no_other_that_came_there() {
        let mut room = room("close-front-moves").await;
        let shared = Arc::clone(&room.shared);
        let close = || window_action(&shared, WmAction::CloseWindow { id: "1".into() }, false);
        const FRONT: &str = "Fecho a janela sem título de «Reader», a que está na frente?";
        const BEHIND: &str = "Fecho a janela sem título de «Reader», a que não está na frente?";
        for go in [false, true] {
            untitled(&room, ["org.example.Reader", "org.example.Editor", "org.example.Viewer"]).await;
            let user = async {
                let (ask, answer) = room.asked().await;
                assert_eq!(ask.line(), FRONT);
                brings_to_the_front(&shared, "2").await;
                answer.send(true).unwrap();
                // that yes was for the one in front: it closes neither, and the same window is asked about as it is now
                let (ask, answer) = room.asked().await;
                assert_eq!((ask.line().as_str(), closed(&room).len()), (BEHIND, 0));
                answer.send(go).unwrap();
            };
            let (done, ()) = tokio::join!(close(), user);
            assert_eq!(done, if go { Ok(()) } else { Err(SAID_NO.into()) });
            assert_eq!(closed(&room), if go { vec!["1".to_string()] } else { Vec::new() });
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
        }
        // the HUD takes the keyboard with the answer: nothing came to the front, so it is asked once
        untitled(&room, ["org.example.Reader", "org.example.Editor", "org.example.Viewer"]).await;
        let user = async {
            let (ask, answer) = room.asked().await;
            assert_eq!(ask.line(), FRONT);
            {
                let mut st = shared.lock().await;
                st.wm_state.windows.iter_mut().for_each(|w| w.focused = false);
                st.wm_state.focused_window = None;
            }
            answer.send(true).unwrap();
        };
        let (done, ()) = tokio::join!(close(), user);
        assert_eq!((done, closed(&room)), (Ok(()), vec!["1".to_string(); 2]));
        assert!(room.cards.none_came());
    }

    #[tokio::test]
    async fn closing_what_is_not_saved_says_that_it_is_lost_and_one_yes_is_for_that_title_once() {
        let mut room = room("close-unsaved").await;
        let shared = Arc::clone(&room.shared);
        let titled = async |title: &str| shared.lock().await.wm_state.windows[0].title = title.into();
        let close = || window_action(&shared, WmAction::CloseWindow { id: "1".into() }, true);
        let closed = |seen: &StdMutex<Vec<serde_json::Value>>| seen.lock().unwrap().iter().filter(|r| r.to_string().contains("close")).count();
        const ASKS: &str = "Fecho a janela «*ata.md»? O que não foi salvo se perde.";
        titled("*ata.md").await;
        for sent in 1..=2 {
            // the yes before this one closed it once, and is over
            let user = async {
                let (question, answer) = room.asked().await;
                assert_eq!(question.line(), ASKS);
                answer.send(true).unwrap();
            };
            assert_eq!(tokio::join!(close(), user).0, Ok(()));
            assert_eq!(closed(&room.seen), sent);
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
        }
        // the title changes while the user reads: that yes closes nothing, and it is asked once more
        for (was, is, now) in [
            ("ata.md", "*ata.md", ASKS),
            ("*ata.md", "*contas.md", "Fecho a janela «*contas.md»? O que não foi salvo se perde."),
        ] {
            titled(was).await;
            let user = async {
                let (_, answer) = room.asked().await;
                titled(is).await;
                answer.send(true).unwrap();
                let (question, answer) = room.asked().await;
                assert!(question.line().starts_with(now), "{}", question.line());
                answer.send(false).unwrap();
            };
            let (done, ()) = tokio::join!(window_action(&shared, WmAction::CloseWindow { id: "1".into() }, false), user);
            assert_eq!((done, closed(&room.seen)), (Err(SAID_NO.into()), 2), "{was} {is}");
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
        }
        // a key that closes it says so too, and a private window tells what is lost without its title
        let keys = Subject { kind: Kind::Close, keys: Some("Ctrl+W".into()), title: "*ata.md".into(), role: String::new(), near: Vec::new(), dialog: false, ..delete_album() };
        assert!(line(&keys).starts_with("Aperto Ctrl+W e fecho «*ata.md»? O que não foi salvo se perde."), "{}", line(&keys));
        let which = Some(Which { program: "KeePassXC".into(), private: true, place: Some(Place::Behind) });
        let hidden = Subject { private: true, which, keys: None, role: "window".into(), ..keys.clone() };
        assert!(line(&hidden).starts_with("Fecho a janela privada de «KeePassXC», a que não está na frente? O que não foi salvo se perde."), "{}", line(&hidden));
        assert!(!line(&Subject { title: "ata.md".into(), ..keys }).contains("se perde"));
        // the button that throws it away, and no button of another box
        for (kind, near, name, told) in [
            (Kind::Close, "Deseja salvar as alterações em ata.md?", "Não", true),
            (Kind::Close, "Save changes to minutes.md before closing?", "Discard", true),
            (Kind::Erase, "Excluir o álbum Praia?", "Excluir", false),
            (Kind::Close, "Encerrar a sessão?", "Encerrar", false),
        ] {
            for dialog in [true, false] {
                let press = Subject { kind, name: name.into(), near: vec![near.into()], dialog, ..delete_album() };
                assert_eq!(line(&press).contains("? O que não foi salvo se perde."), told, "{}", line(&press));
            }
        }
    }
}
