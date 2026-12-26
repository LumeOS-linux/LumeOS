// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact UI grounding: the interactive elements of the focused window, with global coordinates.
//!
//! Models are good at choosing *which* element to click and bad at saying *where* it is
//! (`gpt-realtime-2.1` hit 1 of 24 targets from a screenshot, 24 of 24 from this list), so no
//! model ever produces a coordinate when a scene is available. It answers with an element id and
//! this module turns the id into the live on-screen centre.
//!
//! Wayland clients cannot know where they are on the desktop, so AT-SPI extents are relative to
//! the client's own surface. `lume-comp` knows the window rectangle, and [`WindowMapping`] joins
//! both: it removes the client's shadow inset and adds the server-side titlebar.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::stream::{self, StreamExt};
use futures_util::future::join_all;
use lume_wm::{WmState, WmWindow};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

mod desenho;
pub(crate) use desenho::{Site, Spot};

use crate::actions::is_browser;
use crate::brake::{Admitted, Clear};

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const TEXT: &str = "org.a11y.atspi.Text";
const DOCUMENT: &str = "org.a11y.atspi.Document";
const HYPERLINK: &str = "org.a11y.atspi.Hyperlink";
const COLLECTION: &str = "org.a11y.atspi.Collection";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";

/// Coordinates relative to the client's toplevel surface (`ATSPI_COORD_TYPE_WINDOW`).
const COORD_WINDOW: u32 = 1;
const SCROLL_ANYWHERE: u32 = 6;

/// One slow application must never hold a turn hostage.
const CALL_TIMEOUT: Duration = Duration::from_millis(250);
/// The same for a whole text: an app that is busy taking it in is slow to give it back.
const TEXT_CALL_TIMEOUT: Duration = Duration::from_secs(1);
const WORDS_TIMEOUT: Duration = Duration::from_millis(500);
const BUILD_TIMEOUT: Duration = Duration::from_millis(1200);
/// A click waits no longer than this for the app to say that its target is still there.
const STILL_IN: Duration = Duration::from_millis(100);
/// The same for the pages that are there before one opens, all of them together, and for what one app says of its windows.
const PAGES_IN: Duration = Duration::from_millis(200);
const FRAMES_IN: Duration = Duration::from_millis(100);
/// Firefox tells where the things of a page are only from the second time on that it is asked: the first question
/// wakes it, and it was there 14 to 19 ms later. It is asked again this often, and in all for this long.
const WAKES_EVERY: Duration = Duration::from_millis(10);
const WAKES: Duration = Duration::from_millis(300);
/// What Firefox answers meanwhile.
const ASLEEP: (i32, i32, i32, i32) = (-1, -1, -1, -1);
const MAX_MATCHES: i32 = 600;
const MAX_LISTED: usize = 180;
const PARALLEL_CALLS: usize = 48;

// AtspiStateType bits.
const STATE_ACTIVE: u32 = 1;
const STATE_BUSY: u32 = 3;
const STATE_CHECKED: u32 = 4;
const STATE_DEFUNCT: u32 = 6;
pub const STATE_EDITABLE: u32 = 7;
const STATE_EXPANDABLE: u32 = 9;
const STATE_EXPANDED: u32 = 10;
pub(crate) const STATE_FOCUSED: u32 = 12;
pub const STATE_MULTI_LINE: u32 = 17;
const STATE_SELECTABLE: u32 = 22;
const STATE_SELECTED: u32 = 23;
const STATE_SHOWING: u32 = 25;
const STATE_VISIBLE: u32 = 30;
const STATE_HAS_POPUP: u32 = 42;

const ROLE_PASSWORD: u32 = 40;
const ROLE_TERMINAL: u32 = 60;
/// What can take the keys of a terminal: a terminal, a text, an entry.
const TERMINAL_FIELDS: &[u32] = &[ROLE_TERMINAL, 61, 79];
/// Alert, dialog, file chooser and the like: what they say is about their buttons.
const BOXES_AROUND: &[u32] = &[2, 16, 19, 69];
const ROLE_ICON: u32 = 26;
const ROLE_IMAGE: u32 = 27;
/// Icon, image, label, table cell, column header, row header, text, paragraph, heading, static: what says something and
/// is no control. A click there puts the cursor, chooses the cell or opens the picture.
const SAYS_ROLES: &[u32] = &[ROLE_ICON, ROLE_IMAGE, 29, 56, 57, 58, 61, 73, 83, 116];
const ROLE_ALERT: u32 = 2;
const ROLE_FRAME: u32 = 23;
const ROLE_TOOL_BAR: u32 = 63;
const ROLE_FORM: u32 = 87;
const ROLE_HEADING: u32 = 83;
const ROLE_APPLICATION: u32 = 75;
/// Menu, menu bar, popup menu, and the list that a combo box opens.
const MENUS_AROUND: &[u32] = &[33, 34, 41, 11];
/// The way up to the page can be long, and the page slow.
const ADDRESS_TIMEOUT: Duration = Duration::from_millis(900);
/// All the time the text around one element may take.
const AROUND_TIMEOUT: Duration = Duration::from_millis(800);
/// Objects read for it.
const MOST_AROUND: usize = 200;
/// `DOCUMENT_FRAME`, `DOCUMENT_TEXT`, `DOCUMENT_WEB`, `DOCUMENT_EMAIL`.
const DOCUMENT_ROLES: &[u32] = &[82, 94, 95, 96];
/// Alert, dialog, menu, popup menu, window, list box: surfaces that open above the page.
const POPUP_ROLES: &[u32] = &[2, 16, 33, 41, 69, 98];
/// Alert, dialog, status bar, notification, info bar: what an app puts up to be read at once.
const NOTICE_ROLES: &[u32] = &[2, 16, 54, 101, 102];
/// Icon, image, label, table cell, tooltip, paragraph, heading, section, static: what a page says and nobody
/// can click.
const WORD_ROLES: &[u32] = &[26, 27, 29, 56, 64, 73, 83, 85, 116];
/// More than these at once is another page, and nobody reads them one by one.
const MAX_NEW_WORDS: usize = 40;
/// Icon and image.
const PICTURE_ROLES: &[u32] = &[26, 27];
/// What stands in lines of its own: a list and its points, a cell, a panel, a table, a paragraph, a heading, a section, a row, a quote, an article.
const LINE_ROLES: &[u32] = &[31, 32, 39, 55, 56, 73, 83, 85, 90, 105, 109];

/// What stands for a picture among the parts of a text.
const PICTURE: &str = "\u{fffc}";

/// The parts of a text, each with whether it stands in lines of its own.
fn in_lines(parts: Vec<(String, bool)>) -> String {
    let mut all = String::new();
    let mut before = None;
    for (part, is_a_line) in parts {
        // A picture stands in the line that it is in.
        let is_a_picture = part == PICTURE && !is_a_line;
        if let Some(was_a_line) = before.replace(is_a_line) {
            all.push(if (was_a_line || is_a_line) && !is_a_picture { '\n' } else { ' ' });
        }
        all.push_str(&part);
    }
    all
}
/// Menu and popup menu.
const MENU_ROLES: &[u32] = &[33, 41];
/// Filler, layered pane, panel, root pane: views that only hold other views.
const CONTAINER_ROLES: &[u32] = &[20, 30, 39, 46];

/// First word of the toolbar button that replaces "Reload" while a page arrives.
const STOP_WORDS: &[&str] = &["stop", "parar", "interromper", "detener", "cancel"];
/// Scenes whose ids still work. Waiting for a page takes several looks, and the model answers with
/// an id of the list it got before them.
const RECENT_SCENES: usize = 40;
/// New or gone elements named after an action. More than that is another page, not a menu.
const MAX_NEWS: usize = 16;

const NO_TREE: &str = "exposes no accessibility tree";
const NO_APP: &str = "no application is exposing accessibility yet";

/// `(AtspiRole, short label shown to the model)`.
const INTERACTIVE_ROLES: &[(u32, &str)] = &[
    (7, "checkbox"),
    (8, "menuitem"),
    (11, "combo"),
    (32, "item"),
    (33, "menu"),
    (35, "menuitem"),
    (37, "tab"),
    (ROLE_PASSWORD, "password"),
    (43, "button"),
    (44, "radio"),
    (45, "menuitem"),
    (51, "slider"),
    (52, "spin"),
    (61, "text"),
    (62, "toggle"),
    (76, "entry"),
    (79, "entry"),
    (88, "link"),
    (91, "item"),
    (129, "button"),
    (130, "switch"),
];

fn role_label(role: u32) -> Option<&'static str> {
    INTERACTIVE_ROLES.iter().find(|(r, _)| *r == role).map(|(_, l)| *l)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    /// Whether `now`, the same thing a moment later, is so far from here that a point on it may be on the next one.
    pub(crate) fn is_elsewhere(&self, now: &Self) -> bool {
        let ((x, y), (now_x, now_y)) = (self.center(), now.center());
        (now_x - x).abs() > self.w / 4.0 || (now_y - y).abs() > self.h / 4.0
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let w = (self.x + self.w).min(other.x + other.w) - x;
        let h = (self.y + self.h).min(other.y + other.h) - y;
        (w >= 1.0 && h >= 1.0).then_some(Self { x, y, w, h })
    }
}

/// Converts surface-local AT-SPI coordinates into global logical desktop coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct WindowMapping {
    /// Global position of the client surface's `(0, 0)`.
    pub origin_x: f64,
    pub origin_y: f64,
    /// Invisible shadow border the client draws around its window (Chrome: 10 px).
    pub inset: f64,
    /// Server-side titlebar `lume-comp` counts as part of the window (32 px, 0 without SSD).
    pub titlebar: f64,
    /// Visible client area in global coordinates.
    pub content: Rect,
}

impl WindowMapping {
    /// Derives the mapping from the compositor window and the client's own frame `(x, y, w, h)`.
    /// Returns `None` when both disagree, which must never be papered over with a guess.
    ///
    /// The frame does not always start at `(0, 0)`: a floating Firefox reports `(20, 20)`, the
    /// shadow it would draw, and adds it to the position of everything inside.
    pub fn derive(win: &WmWindow, frame: (i32, i32, i32, i32)) -> Option<Self> {
        let (frame_x, frame_y) = (f64::from(frame.0), f64::from(frame.1));
        let (frame_w, frame_h) = (f64::from(frame.2), f64::from(frame.3));
        let (wx, wy) = (f64::from(win.x), f64::from(win.y));
        let (ww, wh) = (f64::from(win.width), f64::from(win.height));
        if ww < 1.0 || wh < 1.0 || frame_w < 1.0 || frame_h < 1.0 {
            return None;
        }
        let inset = (frame_w - ww) / 2.0;
        let titlebar = wh - (frame_h - 2.0 * inset);
        if !(-1.0..=80.0).contains(&inset) || !(-2.0..=80.0).contains(&titlebar) {
            return None;
        }
        let inset = inset.max(0.0);
        let titlebar = titlebar.max(0.0);
        Some(Self {
            origin_x: wx - inset - frame_x,
            origin_y: wy + titlebar - inset - frame_y,
            inset,
            titlebar,
            content: Rect { x: wx, y: wy + titlebar, w: ww, h: wh - titlebar },
        })
    }

    /// `unit` is how many of the app's pixels make a logical one, see [`page_unit`].
    fn to_global(self, (x, y, w, h): (i32, i32, i32, i32), unit: f64) -> Rect {
        Rect {
            x: self.origin_x + f64::from(x) / unit,
            y: self.origin_y + f64::from(y) / unit,
            w: f64::from(w) / unit,
            h: f64::from(h) / unit,
        }
    }

    /// Point to ask the app about. `hit_scale` is the unit it expects, see [`SceneClient::hit_scale`].
    fn to_surface(self, (x, y): (f64, f64), hit_scale: f64) -> (i32, i32) {
        (
            ((x - self.origin_x) * hit_scale).round() as i32,
            ((y - self.origin_y) * hit_scale).round() as i32,
        )
    }
}

/// What the app says of an element right before a click.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Still {
    /// It is there, and this is a point of it.
    There { point: (f64, f64), rect: Rect },
    /// The app does not have that object any more. The page may have made it anew.
    Lost,
    /// It is not to be clicked, and why.
    Gone(&'static str),
    /// Nobody knows.
    Untold,
}

/// Stable D-Bus address of an accessible object.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObjRef {
    bus: String,
    path: String,
}

#[cfg(test)]
impl ObjRef {
    pub fn for_test(bus: &str, path: &str) -> Self {
        Self { bus: bus.into(), path: path.into() }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Element {
    pub id: u32,
    pub role: &'static str,
    pub name: String,
    pub rect: Rect,
    pub offscreen: bool,
    pub states: u64,
    #[serde(skip)]
    pub obj: ObjRef,
    /// Unit of the positions inside the page this element is in, see [`page_unit`]. `None` for
    /// the window's own controls, which are always in logical pixels.
    #[serde(skip)]
    pub page: Option<f64>,
    /// In a menu that the app opened over its window. The app tells its place from the corner of that menu, and
    /// where the menu is nobody says: `rect` is worth nothing.
    #[serde(rename = "in_open_menu")]
    pub menu: bool,
}

impl Element {
    /// Whether a click on it may open a menu.
    pub fn may_open_a_menu(&self) -> bool {
        !self.is_editable() && (self.role == "menu" || self.has(STATE_HAS_POPUP))
    }

    /// Whether `name` can be this element. Models shorten long names and drop symbols.
    pub fn is_called(&self, name: &str) -> bool {
        let letters = |s: &str| -> String {
            s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
        };
        let (mine, said) = (letters(&self.name), letters(name));
        said.is_empty() || mine.is_empty() || mine.contains(&said) || said.contains(&mine)
    }

    fn unit(&self) -> f64 {
        self.page.unwrap_or(1.0)
    }

    fn has(&self, bit: u32) -> bool {
        self.states >> bit & 1 == 1
    }

    pub fn is_editable(&self) -> bool {
        matches!(self.role, "entry" | "password") || self.has(STATE_EDITABLE)
    }

    /// Whether pressing it opens a menu, or shows and hides something.
    pub fn opens(&self) -> bool {
        self.has(STATE_EXPANDABLE) || self.has(STATE_EXPANDED) || self.has(STATE_HAS_POPUP)
    }

    pub fn is_password(&self) -> bool {
        self.role == "password"
    }
}

/// Snapshot of what can be clicked in the focused window.
#[derive(Debug, Clone, Serialize)]
pub struct Scene {
    pub rev: u32,
    pub window_id: String,
    pub app_id: String,
    pub title: String,
    pub mapping: Option<WindowMapping>,
    pub elements: Vec<Element>,
    /// Why `elements` is empty, when it is.
    pub note: Option<String>,
    /// The app was asked and has no tree at all. Empty for any other reason, such as a reading that took too
    /// long, says nothing of the app.
    pub no_tree: bool,
    /// There is a page with something in it, also when nothing in it can be operated, as with a drawing.
    #[serde(skip)]
    pub has_page: bool,
    /// The page has controls, and the app told of none of them where it is.
    #[serde(skip)]
    pub silent: bool,
    /// The page is still arriving, so what is listed may be the old page or half of the new one.
    pub loading: bool,
    pub build_ms: u64,
    #[serde(skip)]
    frame: Option<ObjRef>,
    #[serde(skip)]
    toolkit: Option<String>,
}

/// Something the window says that is no control, so it is not in `Scene::elements`.
#[derive(Debug, Clone, PartialEq)]
pub struct Words {
    pub obj: ObjRef,
    /// It is a notice or a dialog, or in one.
    pub notice: bool,
    /// What a notice that was there said before.
    pub before: Option<String>,
    pub said: String,
}

impl Words {
    /// A notice that said the same before.
    pub fn is_old(&self) -> bool {
        self.before.as_deref() == Some(self.said.as_str())
    }

    /// Only the numbers of a notice changed: letters that are left, a clock.
    pub fn only_counts(&self) -> bool {
        let bare = |said: &str| said.chars().filter(|c| !c.is_ascii_digit()).collect::<String>();
        self.before.as_deref().is_some_and(|before| bare(before) == bare(&self.said))
    }
}

/// What tells one page of a shop from another, whatever their titles say. `None` for what the app does not tell.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct About {
    pub address: Option<String>,
    /// The main heading.
    pub heading: Option<String>,
}

/// What a window says besides its controls: see [`SceneClient::words_shown`].
#[derive(Debug, Clone, Default)]
pub struct WordsShown {
    all: HashSet<ObjRef>,
    /// `None` for one that cannot be read.
    notices: HashMap<ObjRef, Option<String>>,
}

/// An element whose position shows how far a page went.
#[derive(Debug, Clone)]
pub struct Mark {
    obj: ObjRef,
    unit: f64,
}

/// Distance between two looks at the same marks, along one axis. Only what moved counts: a page
/// has headers and side bars that stay. `None` when the app no longer knows any of them.
pub fn travel(
    before: &[Option<(f64, f64)>],
    after: &[Option<(f64, f64)>],
    horizontal: bool,
) -> Option<f64> {
    let along = |(x, y): (f64, f64)| if horizontal { x } else { y };
    let steps: Vec<f64> = before
        .iter()
        .zip(after)
        .filter_map(|(a, b)| Some((along((*b)?) - along((*a)?)).abs()))
        .collect();
    if steps.is_empty() {
        return None;
    }
    let mut moved: Vec<f64> = steps.into_iter().filter(|d| *d >= 1.0).collect();
    moved.sort_by(f64::total_cmp);
    Some(moved.get(moved.len() / 2).copied().unwrap_or(0.0))
}

/// Whether another page took the place of the one with the parts `before`: something is gone, and something else is there. What
/// only came is a notice, and what only went was one.
pub(crate) fn is_next_page(before: &[String], now: &[String]) -> bool {
    let without = |a: &[String], b: &[String]| a.iter().any(|part| !b.contains(part));
    without(before, now) && without(now, before)
}

impl Scene {
    /// The app of the window has no tree, or no app at all has one.
    pub(crate) fn is_blind(&self) -> bool {
        self.no_tree || self.note.as_deref() == Some(NO_APP)
    }

    #[cfg(test)]
    pub(crate) fn of_no_app(win: &WmWindow) -> Self {
        Self::empty(1, Some(win), NO_APP)
    }

    pub(crate) fn empty(rev: u32, win: Option<&WmWindow>, note: impl Into<String>) -> Self {
        Self {
            rev,
            window_id: win.map(|w| w.id.clone()).unwrap_or_default(),
            app_id: win.map(|w| w.app_id.clone()).unwrap_or_default(),
            title: win.map(|w| w.title.clone()).unwrap_or_default(),
            mapping: None,
            elements: Vec::new(),
            note: Some(note.into()),
            no_tree: false,
            silent: false,
            loading: false,
            build_ms: 0,
            frame: None,
            toolkit: None,
            has_page: false,
        }
    }

    /// Elements to follow while the page under `point` scrolls: the closest ones, because far
    /// ones may belong to a part of the window that stays. Empty when nothing can be followed.
    pub fn marks_near(&self, point: (f64, f64)) -> Vec<Mark> {
        const MARKS: usize = 10;
        let in_page = self.elements.iter().any(|e| e.page.is_some());
        // A browser without a page has not described it yet, and its toolbar never moves.
        if !in_page && matches!(self.toolkit.as_deref(), Some("Gecko" | "Chromium")) {
            return Vec::new();
        }
        let mut near: Vec<(f64, &Element)> = self
            .elements
            .iter()
            .filter(|e| e.page.is_some() == in_page)
            .map(|e| {
                let (x, y) = e.rect.center();
                ((x - point.0).hypot(y - point.1), e)
            })
            .collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        near.into_iter().take(MARKS).map(|(_, e)| Mark { obj: e.obj.clone(), unit: e.unit() }).collect()
    }

    /// Pixels a page moves for each unit of [`DiveInputOp::PointerScroll`], of which the
    /// compositor makes a wheel notch with 15. Measured by `bench/lab/scroll.py`.
    ///
    /// [`DiveInputOp::PointerScroll`]: lume_wm::DiveInputOp::PointerScroll
    pub fn pixels_per_wheel_unit(&self) -> f64 {
        if self.toolkit.as_deref() == Some("Gecko") { 8.8 } else { 8.0 }
    }

    /// Fingerprint of everything the model can see: title, elements and their states.
    pub fn signature(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        (&self.window_id, &self.title).hash(&mut h);
        for e in &self.elements {
            (e.role, &e.name, e.states, e.offscreen).hash(&mut h);
        }
        h.finish()
    }

    /// [`Self::signature`] without what a mere click changes, such as the focus.
    pub fn content(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        (&self.window_id, &self.title).hash(&mut h);
        for e in self.elements.iter().filter(|e| !e.offscreen) {
            (e.role, &e.name).hash(&mut h);
        }
        h.finish()
    }

    /// What an action changed, in words the model can act on. "Something changed" made it announce
    /// a new game while a menu was waiting for a choice, so the new elements are named.
    pub fn change_since(&self, before: &Scene) -> String {
        let mut out = if self.window_id != before.window_id {
            format!("another window is active now: {:?}", self.title)
        } else if self.title != before.title {
            format!("the page changed from {:?} to {:?}", before.title, self.title)
        } else if self.elements.is_empty() {
            "unknown: this app does not describe its screen".into()
        } else {
            let (new, gone) = (self.appeared_since(before), before.appeared_since(self));
            let mut parts = Vec::new();
            if !new.is_empty() {
                parts.push(format!("appeared: {}", names(&new, true)));
            }
            if !gone.is_empty() {
                parts.push(format!("went away: {}", names(&gone, false)));
            }
            if !parts.is_empty() {
                parts.join(". ")
            } else if self.signature() != before.signature() {
                "only the state of some elements changed (focus, selection)".into()
            } else {
                "nothing changed in the element list. Games, drawings and plain text are not in it: look at the window to see them".into()
            }
        };
        if self.loading {
            out.push_str(". The page is still loading");
        }
        out
    }

    pub fn asks_to_sign_in(&self) -> bool {
        self.elements.iter().any(|e| e.is_password() && !e.offscreen)
    }

    /// Visible elements that were not there before. When a name exists twice, as a difficulty in a
    /// bar and in the menu that just opened, only the new one counts.
    pub fn appeared_since(&self, before: &Scene) -> Vec<&Element> {
        let mut old: HashMap<(&str, &str), Vec<(f64, f64)>> = HashMap::new();
        for e in before.elements.iter().filter(|e| !e.offscreen) {
            old.entry((e.role, e.name.as_str())).or_default().push(e.rect.center());
        }
        let mut left: Vec<(f64, &Element)> = Vec::new();
        for e in self.elements.iter().filter(|e| !e.offscreen) {
            let (x, y) = e.rect.center();
            let places = old.get(&(e.role, e.name.as_str())).map(Vec::as_slice).unwrap_or_default();
            let moved = places.iter().map(|(a, b)| (a - x).hypot(b - y)).fold(f64::MAX, f64::min);
            left.push((moved, e));
        }
        // Each old element explains one of the new ones, the closest first.
        left.sort_by(|a, b| a.0.total_cmp(&b.0));
        left.retain(|(_, e)| match old.get_mut(&(e.role, e.name.as_str())) {
            Some(places) => places.pop().is_none(),
            None => true,
        });
        let mut new: Vec<&Element> = left.into_iter().map(|(_, e)| e).collect();
        new.sort_by_key(|e| e.id);
        new
    }

    /// Whether the app has a window on the accessibility bus.
    pub fn describes_itself(&self) -> bool {
        self.frame.is_some()
    }

    /// Whether the app says that it shows pages, as a browser and programs made of one do.
    pub fn is_web(&self) -> bool {
        matches!(self.toolkit.as_deref(), Some("Chromium" | "Gecko"))
    }

    /// Whether it was read from the same toplevel of the same app.
    pub(crate) fn is_of_the_frame_of(&self, other: &Scene) -> bool {
        self.window_id == other.window_id && self.frame == other.frame
    }

    /// Whether a menu is open over the window. Where, only a picture shows.
    pub fn menu_open(&self) -> bool {
        self.elements.iter().any(|e| e.menu && !e.offscreen)
    }

    /// The entries of the open menu with this name. The one that is called just so comes before the ones that are only
    /// without the shortcut that the app writes in the name.
    pub fn entries_called(&self, name: &str) -> impl Iterator<Item = &Element> {
        let (wanted, plain) = (normalize(name), entry_name(name));
        let is_entry = |e: &&Element| e.menu && !e.offscreen;
        // Who says the shortcut too means that one only.
        let whole = shortcut_at(&wanted).is_some() || self.elements.iter().filter(is_entry).any(|e| normalize(&e.name) == wanted);
        self.elements.iter().filter(is_entry).filter(move |e| if whole { normalize(&e.name) == wanted } else { entry_name(&e.name) == plain })
    }

    /// Whether the window went on since `before`, by what it says of itself: another title, or something in it that came or went.
    /// What only counts or tells the time changes by itself, and a menu that opened or closed is no answer either.
    pub fn went_on_since(&self, before: &Scene) -> bool {
        let words = |name: &str| name.chars().filter(|c| c.is_alphabetic()).flat_map(char::to_lowercase).collect::<String>();
        let half = |scene: &Self| scene.window_id.is_empty() || scene.elements.is_empty() || scene.loading;
        if half(self) || half(before) || self.window_id != before.window_id {
            // Another window in front may be of anybody, and a page that is still coming shows more by itself.
            return false;
        }
        // Also what is out of sight: a page that moved a little has the same in it.
        let names = |of: &Self| of.elements.iter().filter(|e| !e.menu).map(|e| (e.role, words(&e.name))).filter(|(_, name)| !name.is_empty()).collect::<std::collections::HashSet<_>>();
        words(&self.title) != words(&before.title) || names(self) != names(before)
    }

    /// Whether something other than a menu that came or went tells this screen from `before`.
    pub fn differs_beside_menus(&self, before: &Scene) -> bool {
        let same = |a: &&Element, b: &Scene| b.elements.iter().any(|e| !e.offscreen && (e.role, &e.name, e.has(STATE_CHECKED)) == (a.role, &a.name, a.has(STATE_CHECKED)));
        let new = |a: &Scene, b: &Scene| a.elements.iter().filter(|e| !e.menu && !e.offscreen).any(|e| !same(&e, b));
        (&self.window_id, &self.title) != (&before.window_id, &before.title) || new(self, before) || new(before, self)
    }

    /// Whether the window is still where it was as this was read.
    pub fn is_of(&self, w: &WmWindow) -> bool {
        self.window_id == w.id
            && self.title == w.title
            && self.mapping.is_none_or(|m| {
                let place = [m.content.x, m.content.y - m.titlebar, m.content.w, m.content.h + m.titlebar];
                place.iter().zip([w.x, w.y, w.width, w.height]).all(|(then, now)| (then - f64::from(now)).abs() < 0.5)
            })
    }

    /// What there is to press and to fill in, which tells a page from the next one under the same title. No link, for
    /// advertisements are, and no digit: a clock and a count go on by themselves.
    pub(crate) fn parts(&self) -> Vec<String> {
        let named = self.elements.iter().filter(|e| !e.menu && e.role != "link").map(|e| {
            let name: String = e.name.chars().filter(|c| !c.is_ascii_digit()).collect();
            (e.role, name.trim().to_lowercase())
        });
        let mut parts: Vec<String> = named.filter(|(_, name)| name.chars().any(char::is_alphabetic)).map(|(role, name)| format!("{role} {name}")).collect();
        parts.sort();
        parts.dedup();
        parts
    }

    /// Which one it is of those that are called the same, and how many there are.
    pub(crate) fn among(&self, role: &str, name: &str, at: (f64, f64)) -> Option<(usize, usize)> {
        let same: Vec<&Element> = self.elements.iter().filter(|e| e.role == role && e.name == name).collect();
        Some((same.iter().position(|e| e.rect.contains(at.0, at.1))?, same.len()))
    }

    /// The field at a point, when nothing smaller lies over it.
    pub fn field_at(&self, (x, y): (f64, f64)) -> Option<&Element> {
        let hit = self.elements.iter().filter(|e| !e.offscreen && !e.menu && e.rect.contains(x, y));
        hit.min_by(|a, b| (a.rect.w * a.rect.h).total_cmp(&(b.rect.w * b.rect.h))).filter(|e| e.is_editable())
    }

    /// The field that has the keyboard, if the app says so.
    pub fn focused_field(&self) -> Option<&Element> {
        self.elements.iter().find(|e| e.has(STATE_FOCUSED) && e.is_editable())
    }

    /// Whether the window shows something private, such as a password manager in the side bar.
    pub fn shows_tab(&self, matches: impl Fn(&str) -> bool) -> bool {
        self.elements.iter().any(|e| e.role == "tab" && e.has(STATE_SELECTED) && matches(&e.name))
    }

    pub fn find(&self, id: u32) -> Option<&Element> {
        self.elements.iter().find(|e| e.id == id)
    }

    /// Best element for a free-text description, only when the match is unambiguous.
    pub fn find_by_name(&self, wanted: &str) -> Option<&Element> {
        let wanted = normalize(wanted);
        if wanted.len() < 2 {
            return None;
        }
        let mut exact = self.elements.iter().filter(|e| normalize(&e.name) == wanted);
        match (exact.next(), exact.next()) {
            (Some(one), None) => return Some(one),
            (Some(_), Some(_)) => return None,
            _ => {}
        }
        let mut partial = self.elements.iter().filter(|e| normalize(&e.name).contains(&wanted));
        match (partial.next(), partial.next()) {
            (Some(one), None) => Some(one),
            _ => None,
        }
    }

    /// Elements under a global point, smallest first. Not the ones of a menu, which are somewhere else.
    pub(crate) fn elements_at(&self, x: f64, y: f64) -> Vec<&Element> {
        let mut under: Vec<&Element> =
            self.elements.iter().filter(|e| !e.offscreen && !e.menu && e.rect.contains(x, y)).collect();
        under.sort_by(|a, b| (a.rect.w * a.rect.h).total_cmp(&(b.rect.w * b.rect.h)));
        under
    }

    /// [`Self::to_prompt`] with what the last action brought up at the top: in the middle of the
    /// list, a menu that just opened looks like part of the page.
    pub fn to_prompt_after(&self, before: Option<&Scene>) -> String {
        let list = self.to_prompt();
        let Some(before) = before.filter(|b| b.window_id == self.window_id && b.title == self.title)
        else {
            return list;
        };
        let new = self.appeared_since(before);
        if new.is_empty() || new.len() > MAX_NEWS {
            return list;
        }
        format!("APARECEU NA FRENTE depois da última ação: {}\n{list}", names(&new, true))
    }

    /// Compact text for the model: `id role "name" @x%,y% flags`, in reading order.
    pub fn to_prompt(&self) -> String {
        let mut out = format!("JANELA ATIVA: {} — {:?}\n", self.app_id, self.title);
        if self.loading {
            out.push_str("A página ainda está carregando: a lista pode estar incompleta.\n");
        }
        if self.elements.is_empty() {
            out.push_str(
                "Sem lista de elementos para este app: use `target` com a descrição visual do alvo.\n",
            );
            return out;
        }
        out.push_str("ELEMENTOS CLICÁVEIS (id tipo \"nome\" @posição%x,y):\n");
        if self.menu_open() {
            out.push_str("Há um menu aberto. As entradas marcadas [menu] não têm posição: clique nelas pelo ponto da foto.\n");
        }
        let area = self.mapping.map(|m| m.content);
        let mut unlisted = 0usize;
        for (i, e) in self.elements.iter().enumerate() {
            // Visible elements sort first, so the cap only ever drops the end of a huge page.
            if e.offscreen || i >= MAX_LISTED {
                unlisted += 1;
                continue;
            }
            let (cx, cy) = e.rect.center();
            let (px, py) = area.map_or((0.0, 0.0), |a| {
                ((cx - a.x) / a.w * 100.0, (cy - a.y) / a.h * 100.0)
            });
            out.push_str(&format!("{} {} {:?}", e.id, e.role, e.name));
            out.push_str(&if e.menu { " [menu]".into() } else { format!(" @{px:.0},{py:.0}") });
            for (bit, label) in [
                (STATE_FOCUSED, " [foco]"),
                (STATE_CHECKED, " [marcado]"),
                (STATE_SELECTED, " [selecionado]"),
                (STATE_EXPANDED, " [aberto]"),
            ] {
                if e.has(bit) {
                    out.push_str(label);
                }
            }
            out.push('\n');
        }
        if unlisted > 0 {
            out.push_str(&format!(
                "(+{unlisted} não listados, a maioria fora da área visível: use `target` com o nome, o Dive rola até ele)\n"
            ));
        }
        out
    }
}

fn names(elements: &[&Element], with_ids: bool) -> String {
    let mut out: Vec<String> = elements
        .iter()
        .take(MAX_NEWS)
        .map(|e| {
            let name: String = e.name.chars().take(50).collect();
            if with_ids { format!("{} {} {name:?}", e.id, e.role) } else { format!("{name:?}") }
        })
        .collect();
    if elements.len() > MAX_NEWS {
        out.push(format!("and {} more", elements.len() - MAX_NEWS));
    }
    out.join(", ")
}

fn normalize(s: &str) -> String {
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What stands around an element, see [`SceneClient::text_around`].
#[derive(Default)]
pub struct Surroundings {
    /// The dialog is one that warns.
    pub alert: bool,
    /// `near` is all of a dialog, and not only what is next to the element.
    pub dialog: bool,
    pub form: bool,
    pub menu: bool,
    /// The element is in a bar of tools.
    pub tools: bool,
    pub near: Vec<String>,
    /// Those of `near` that are headings.
    pub heads: Vec<String>,
    /// Text of the element itself, which its name may not tell.
    pub inside: Vec<String>,
}

/// Whether an element is where a terminal takes its keys, as far as its app tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminal {
    Yes,
    No,
    /// It did not say, and that is not a no.
    Untold,
}

/// The name of a menu entry as people say it: "Save as… Ctrl+S" is "save as".
pub(crate) fn entry_name(name: &str) -> String {
    let name = normalize(name);
    let said = shortcut_at(&name).map_or(name.as_str(), |at| &name[..at]);
    let plain = said.trim_end_matches(['…', '.']).trim_end();
    if plain.is_empty() { said.into() } else { plain.into() }
}

/// Where the key combination at the end of a normalized name starts.
fn shortcut_at(name: &str) -> Option<usize> {
    name.match_indices(' ').map(|(at, _)| at).find(|at| is_shortcut(&name[at + 1..].split(' ').collect::<Vec<_>>()))
}

/// Whether these words are one key combination and nothing else, as "alt+shift+r" or "alt+left arrow".
fn is_shortcut(words: &[&str]) -> bool {
    const HELD: [&str; 9] = ["ctrl", "control", "alt", "altgr", "shift", "super", "meta", "cmd", "command"];
    // The keys whose name has more than one word.
    const LONG: [&str; 6] = ["left", "right", "up", "down", "page", "seta"];
    let mut key = words[0];
    while let Some((_, rest)) = key.split_once('+').filter(|(held, rest)| HELD.contains(held) && !rest.is_empty()) {
        key = rest;
    }
    key.len() < words[0].len() && (words.len() == 1 || LONG.contains(&key) && words.len() <= 4)
}

/// Outcome of re-checking an element right before the click.
#[derive(Debug, Clone, Serialize)]
pub struct LiveTarget {
    pub rect: Rect,
    pub point: (f64, f64),
    /// `pass`, `covered` (something else is on top) or `unknown` (app cannot answer).
    pub hit_test: &'static str,
    pub covered_by: Option<String>,
    pub scrolled: bool,
}

#[derive(Default)]
struct ClientState {
    conn: Option<zbus::Connection>,
    rev: u32,
    /// Recent scenes, newest last: the model may answer with an id from the previous one.
    recent: Vec<Arc<Scene>>,
    /// Unit of the hit tests of each app (bus name) at each output scale.
    hit_scales: HashMap<(String, u64), f64>,
}

/// Long-lived AT-SPI client. Cloning shares the connection and the scene history.
#[derive(Clone, Default)]
pub struct SceneClient {
    inner: Arc<Mutex<ClientState>>,
}

impl SceneClient {
    /// Whether apps are told that somebody asks them to describe their windows.
    pub(crate) async fn session_accessibility() -> Result<bool, String> {
        crate::session::reach("accessibility bus")?;
        let session = zbus::Connection::session().await.map_err(|e| e.to_string())?;
        let reply = session
            .call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.freedesktop.DBus.Properties"), "Get", &("org.a11y.Status", "IsEnabled"))
            .await
            .map_err(|e| e.to_string())?;
        let value: zbus::zvariant::OwnedValue = reply.body().deserialize().map_err(|e| e.to_string())?;
        bool::try_from(value).map_err(|e| e.to_string())
    }

    /// Tells them, or takes it back. `at-spi-bus-launcher` writes it into the settings of the desktop too, where it
    /// stays after the Dive and after the session: only `a11y.rs` calls this, which writes down what it was like.
    pub(crate) async fn set_session_accessibility(on: bool) -> Result<(), String> {
        #[cfg(test)]
        {
            tests::A11Y_ASKED.with(|asked| asked.set(asked.get() + usize::from(on)));
            if crate::a11y::tests::NOW.get().is_some() {
                return Ok(());
            }
        }
        crate::session::reach("accessibility bus")?;
        let session = zbus::Connection::session().await.map_err(|e| e.to_string())?;
        session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.freedesktop.DBus.Properties"),
                "Set",
                &("org.a11y.Status", "IsEnabled", zbus::zvariant::Value::from(on)),
            )
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// A client of a bus that a test made up, and never of the one of the session.
    #[cfg(test)]
    pub async fn on_bus(address: &str) -> Self {
        crate::session::program(address.trim_start_matches("unix:path=")).unwrap();
        let conn = zbus::connection::Builder::address(address).unwrap().build().await.unwrap();
        let client = Self::default();
        client.inner.lock().await.conn = Some(conn);
        client
    }

    /// Whether there is an app to ask, see [`Self::connection`]. A test may only describe its screen.
    #[cfg(test)]
    pub(crate) async fn has_app(&self) -> bool {
        self.inner.lock().await.conn.is_some()
    }

    async fn connection(&self) -> Result<zbus::Connection, String> {
        let mut st = self.inner.lock().await;
        if let Some(conn) = &st.conn {
            return Ok(conn.clone());
        }
        // A test must never read the windows of whoever runs it: it brings its own bus, see `on_bus`.
        if cfg!(test) {
            return Err("no accessibility bus in tests".into());
        }
        let session = zbus::Connection::session()
            .await
            .map_err(|e| format!("session bus unavailable: {e}"))?;
        let reply = session
            .call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &())
            .await
            .map_err(|e| format!("org.a11y.Bus unavailable: {e}"))?;
        let addr: String = reply.body().deserialize().map_err(|e| e.to_string())?;
        let conn = zbus::connection::Builder::address(addr.as_str())
            .map_err(|e| e.to_string())?
            .build()
            .await
            .map_err(|e| format!("accessibility bus connect failed: {e}"))?;
        st.conn = Some(conn.clone());
        Ok(conn)
    }

    /// Builds the scene for the focused window. Never fails: problems end up in `Scene::note`.
    pub async fn build(&self, wm: &WmState) -> Arc<Scene> {
        let started = Instant::now();
        let rev = {
            let mut st = self.inner.lock().await;
            st.rev += 1;
            st.rev
        };
        let win = wm
            .focused_window
            .as_deref()
            .and_then(|fid| wm.windows.iter().find(|w| w.id == fid))
            .or_else(|| wm.windows.iter().find(|w| w.focused));
        let mut scene = match win {
            None => Scene::empty(rev, None, "no focused window"),
            Some(win) => match tokio::time::timeout(BUILD_TIMEOUT, self.build_for(rev, win, wm, output_scale(wm, win))).await {
                Ok(Ok(scene)) => scene,
                Ok(Err(note)) => {
                    let no_tree = note.ends_with(NO_TREE);
                    Scene { no_tree, ..Scene::empty(rev, Some(win), note) }
                }
                Err(_) => Scene::empty(rev, Some(win), "accessibility query timed out"),
            },
        };
        scene.build_ms = started.elapsed().as_millis() as u64;
        let scene = Arc::new(scene);
        let mut st = self.inner.lock().await;
        if scene.note.as_deref().is_some_and(|n| n.contains("bus")) {
            // Reconnect next time: the accessibility bus may have restarted.
            st.conn = None;
        }
        st.recent.push(Arc::clone(&scene));
        if st.recent.len() > RECENT_SCENES {
            st.recent.remove(0);
        }
        scene
    }

    /// Whether the process shows any window on the accessibility bus. `None`: the bus did not say.
    pub(crate) async fn describes_itself(&self, pid: u32) -> Option<bool> {
        #[cfg(test)]
        if let Some(says) = tests::DESCRIBES.get() {
            tests::DESCRIBES_ASKED.set(tests::DESCRIBES_ASKED.get() + 1);
            return says;
        }
        let conn = self.connection().await.ok()?;
        for app in children(&conn, &ObjRef { bus: REGISTRY.into(), path: ROOT.into() }).await {
            if process_of(&conn, &app.bus).await == Some(pid) && !children(&conn, &app).await.is_empty() {
                return Some(true);
            }
        }
        Some(false)
    }

    /// Whether the app of `win` lists a menu that is open over it. Only that is asked, and not what is on the window.
    /// `None`: it did not say.
    pub(crate) async fn shows_menu(&self, win: &WmWindow, wm: &WmState) -> Option<bool> {
        let conn = self.connection().await.ok()?;
        let frame = find_frame(&conn, win, wm).await.ok()??;
        if let Some(menus) = matches(&conn, &frame, MENU_ROLES.iter().copied(), STATE_SHOWING).await {
            return Some(!menus.is_empty());
        }
        let outer = extents(&conn, &frame).await?;
        Some(!walk(&conn, &frame, outer, 1.0).await.1.is_empty())
    }

    #[cfg(test)]
    pub(crate) async fn remember(&self, scene: Scene) {
        self.inner.lock().await.recent.push(Arc::new(scene));
    }

    pub async fn latest(&self) -> Option<Arc<Scene>> {
        self.inner.lock().await.recent.last().cloned()
    }

    /// Finds an id in the recent scenes (ids are unique across them).
    pub async fn lookup(&self, id: u32) -> Option<(Arc<Scene>, Element)> {
        #[cfg(test)]
        if let Some(scene) = crate::actions::tests::described()
            && let Some(element) = scene.find(id).cloned()
        {
            return Some((scene, element));
        }
        let st = self.inner.lock().await;
        st.recent
            .iter()
            .rev()
            .find_map(|s| s.find(id).map(|e| (Arc::clone(s), e.clone())))
    }

    async fn build_for(&self, rev: u32, win: &WmWindow, wm: &WmState, output_scale: f64) -> Result<Scene, String> {
        let conn = self.connection().await?;
        let frame = find_frame(&conn, win, wm)
            .await?
            .ok_or_else(|| format!("'{}' {NO_TREE}", win.app_id))?;
        let outer = extents(&conn, &frame)
            .await
            .ok_or_else(|| "frame has no extents".to_string())?;
        let mapping = WindowMapping::derive(win, outer).ok_or_else(|| {
            format!(
                "geometry mismatch: client frame {outer:?}, compositor window {}x{}",
                win.width, win.height
            )
        })?;

        let toolkit = toolkit(&conn, &frame).await;
        let chromium = toolkit.as_deref() == Some("Chromium");
        let page_scale = if chromium { output_scale } else { 1.0 };
        let (refs, pages, menus) = find_interactive(&conn, &frame, outer, page_scale).await?;
        let mut found = read_all(&conn, refs.clone(), mapping, menus.as_ref()).await;
        let mut silent = false;
        if toolkit.as_deref() == Some("Gecko") {
            let asleep: Vec<ObjRef> = found.iter().zip(&refs).filter(|(read, (_, page))| page.is_some() && matches!(read, Read::Asleep)).map(|(_, (obj, _))| obj.clone()).collect();
            if !asleep.is_empty() {
                let (began, many, conn) = (Instant::now(), asleep.len(), &conn);
                let sleeps = |objs: Vec<ObjRef>| async move { join_all(objs.iter().map(|obj| extents(conn, obj))).await.into_iter().map(|area| area == Some(ASLEEP)).collect() };
                let up = found.iter().zip(&refs).any(|(read, (_, page))| page.is_some() && matches!(read, Read::There(_)));
                let left = wake(asleep, up, sleeps).await;
                silent = left == refs.iter().filter(|(_, page)| page.is_some()).count();
                // Their names came with it, also of what was read halfway.
                found = read_all(conn, refs, mapping, menus.as_ref()).await;
                crate::trace::emit("page.woke", json!({ "ms": began.elapsed().as_millis() as u64, "asleep": many, "left": left }));
            }
        }
        let found: Vec<Element> = found.into_iter().filter_map(|read| if let Read::There(e) = read { Some(*e) } else { None }).collect();
        let elements = arrange(found, rev);
        let note = elements.is_empty().then(|| "tree has no interactive elements".to_string());
        let browser = chromium || toolkit.as_deref() == Some("Gecko");
        let busy = join_all(pages.iter().map(|page| read_states(&conn, page))).await;
        let filled = join_all(pages.iter().map(|page| children(&conn, page))).await;
        let loading = busy.into_iter().flatten().any(|s| s >> STATE_BUSY & 1 == 1)
            || browser && elements.iter().any(is_stop_button);
        Ok(Scene {
            rev,
            window_id: win.id.clone(),
            app_id: win.app_id.clone(),
            title: win.title.clone(),
            mapping: Some(mapping),
            elements,
            note,
            no_tree: false,
            silent,
            loading,
            build_ms: 0,
            has_page: filled.into_iter().any(|kids| !kids.is_empty()),
            frame: Some(frame),
            toolkit,
        })
    }

    /// What the app says that its window in front is, and whether it is modal: GTK 4 has no role for a dialog.
    /// `None` while it says nothing of it.
    pub async fn role_in_front(&self, wm: &WmState) -> Option<(u32, bool)> {
        #[cfg(test)]
        {
            let _ = wm;
            tests::ROLE.get()
        }
        #[cfg(not(test))]
        {
            const STATE_MODAL: u32 = 16;
            let win = crate::daemon::in_front(wm)?;
            let conn = self.connection().await.ok()?;
            let look = async {
                let frame = find_frame(&conn, win, wm).await.ok()??;
                let (role, states) = tokio::join!(read_role(&conn, &frame), read_states(&conn, &frame));
                Some((role?, states? >> STATE_MODAL & 1 == 1))
            };
            tokio::time::timeout(CALL_TIMEOUT * 2, look).await.ok()?
        }
    }

    /// The element that really is under a global point. Boxes overlap: on amazon.com.br the category
    /// list reaches under the search field and is smaller, so the smallest box is the wrong one.
    ///
    /// None while a menu is open: it may be over any of them, and the app answers for what is underneath.
    pub async fn element_under(&self, scene: &Scene, wm: &WmState, (x, y): (f64, f64)) -> Option<Element> {
        if scene.menu_open() {
            return None;
        }
        let under = scene.elements_at(x, y);
        let smallest = under.first().copied()?.clone();
        #[cfg(test)]
        if !self.has_app().await {
            return Some(smallest);
        }
        let conn = self.connection().await.ok()?;
        let win = wm.windows.iter().find(|w| w.id == scene.window_id)?;
        let frame = scene.frame.as_ref()?;
        let outer = extents(&conn, frame).await?;
        let mapping = WindowMapping::derive(win, outer)?;
        let hit_scale = self.hit_scale(&conn, scene, output_scale(wm, win)).await;
        let (sx, sy) = mapping.to_surface((x, y), hit_scale);
        let mut known = false;
        for element in under.into_iter().take(6) {
            match hit_test(&conn, frame, element, sx, sy).await {
                HitTest::Same => return Some(element.clone()),
                HitTest::Other(_) => known = true,
                HitTest::Unknown => {}
            }
        }
        (!known).then_some(smallest)
    }

    /// Re-reads an element right before clicking: the page may have moved since the scene was
    /// built. Scrolls it into view when needed, unless there is no `brake` to do it under, and picks a point that really belongs to it.
    pub async fn resolve_live(
        &self,
        scene: &Scene,
        element: &Element,
        wm: &WmState,
        way: Option<&Admitted>,
    ) -> Result<LiveTarget, String> {
        let conn = self.connection().await?;
        let win = wm
            .windows
            .iter()
            .find(|w| w.id == scene.window_id)
            .ok_or_else(|| "the target window was closed".to_string())?;
        let frame = scene.frame.as_ref().ok_or("scene has no frame")?;
        let states = read_states(&conn, &element.obj)
            .await
            .ok_or_else(|| "element no longer exists (page changed)".to_string())?;
        if states >> STATE_DEFUNCT & 1 == 1 {
            return Err("element no longer exists (page changed)".into());
        }
        let outer = extents(&conn, frame).await.ok_or("frame has no extents")?;
        let mapping = WindowMapping::derive(win, outer)
            .ok_or("window geometry changed, rebuild the scene")?;
        let hit_scale = self.hit_scale(&conn, scene, output_scale(wm, win)).await;

        let read_rect = || async {
            extents(&conn, &element.obj)
                .await
                .filter(|(_, _, w, h)| *w > 0 && *h > 0)
                .map(|r| mapping.to_global(r, element.unit()))
        };
        let mut rect = read_rect().await.ok_or("element has no on-screen area")?;
        let mut scrolled = false;
        let (cx, cy) = rect.center();
        if !mapping.content.contains(cx, cy) || states >> STATE_SHOWING & 1 == 0 {
            let way = way.ok_or("element is out of view")?;
            let brake = &way.brake;
            let _ = way.clear().await?.touch(call(&conn, &element.obj, COMPONENT, "ScrollTo", &(SCROLL_ANYWHERE,))).await?;
            scrolled = true;
            // Wait for smooth scrolling to settle: two identical consecutive reads.
            for _ in 0..12 {
                tokio::time::sleep(Duration::from_millis(40)).await;
                brake.check()?;
                let next = read_rect().await.ok_or("element vanished while scrolling")?;
                let settled = next == rect;
                rect = next;
                let (x, y) = rect.center();
                if settled && mapping.content.contains(x, y) {
                    break;
                }
            }
        }
        let visible = rect
            .intersect(&mapping.content)
            .ok_or_else(|| "element is outside the visible window".to_string())?;

        Ok(match point_of(&conn, frame, element, &visible, mapping, hit_scale).await {
            Ok(point) => LiveTarget { rect, point, hit_test: "pass", covered_by: None, scrolled },
            Err(covered_by) => LiveTarget {
                rect,
                point: visible.center(),
                hit_test: if covered_by.is_some() { "covered" } else { "unknown" },
                covered_by,
                scrolled,
            },
        })
    }

    /// Right before a click on an element of the list that the model had: whether that is still the one there, and where. A box that
    /// comes up may have been listed with what the one before it had, for its title is the same and the app told of that one a moment
    /// longer. So a window that `is_new` also has to say that the frame which was read is the one in use.
    pub(crate) async fn still(&self, scene: &Scene, element: &Element, wm: &WmState, is_new: bool) -> Still {
        #[cfg(test)]
        if !self.has_app().await {
            return Still::There { point: element.rect.center(), rect: element.rect };
        }
        let by = tokio::time::Instant::now() + STILL_IN;
        let (Ok(conn), Some(frame), Some(was)) = (self.connection().await, &scene.frame, scene.mapping) else { return Still::Untold };
        let Some(win) = wm.windows.iter().find(|w| w.id == scene.window_id) else { return Still::Gone("its window is gone") };
        let asks = async { tokio::join!(read_states(&conn, frame), extents(&conn, frame), read_element(&conn, element.obj.clone(), element.page, was, Some(element.menu))) };
        // What answers in time and tells nothing is no more: an app says so for an object that it does not have.
        let Ok((states, outer, now)) = tokio::time::timeout_at(by, asks).await else { return Still::Untold };
        let (Some(states), Some(outer)) = (states, outer) else { return Still::Gone("its window is another one now") };
        if states >> STATE_DEFUNCT & 1 == 1 {
            return Still::Gone("its window is another one now");
        }
        if is_new && states >> STATE_ACTIVE & 1 == 0 {
            return Still::Untold;
        }
        let mut now = match now {
            Read::There(now) => *now,
            Read::Asleep => return Still::Untold,
            Read::No => return Still::Lost,
        };
        if now.name != element.name || now.role != element.role {
            return Still::Gone("it is something else now");
        }
        // The window may be in the middle of a move.
        let Some(mapping) = WindowMapping::derive(win, outer) else { return Still::Untold };
        (now.rect.x, now.rect.y) = (now.rect.x + mapping.origin_x - was.origin_x, now.rect.y + mapping.origin_y - was.origin_y);
        let (x, y) = now.rect.center();
        let Some(visible) = now.rect.intersect(&mapping.content).filter(|_| now.states >> STATE_SHOWING & 1 == 1 && mapping.content.contains(x, y)) else {
            return Still::Gone("it is out of sight now");
        };
        // It is the one, and only what may lie over it is left to ask. To find the unit of that takes too long here.
        let there = |point| Still::There { point, rect: visible };
        let Some(unit) = self.known_scale(frame, output_scale(wm, win)).await else { return there(visible.center()) };
        match tokio::time::timeout_at(by, point_of(&conn, frame, &now, &visible, mapping, unit)).await {
            Ok(Ok(point)) => there(point),
            Ok(Err(Some(_))) => Still::Gone("something covers it now"),
            Ok(Err(None)) | Err(_) => there(visible.center()),
        }
    }

    /// Whether the frame of `scene` was read as another window before: that one may be gone, and the app still tell of it.
    pub(crate) async fn was_of_another(&self, scene: &Scene) -> bool {
        let st = self.inner.lock().await;
        scene.frame.is_some() && st.recent.iter().any(|old| old.frame == scene.frame && old.window_id != scene.window_id)
    }

    /// The unit of [`Self::hit_scale`], when nobody has to ask for it.
    async fn known_scale(&self, frame: &ObjRef, output_scale: f64) -> Option<f64> {
        if output_scale == 1.0 {
            return Some(1.0);
        }
        self.inner.lock().await.hit_scales.get(&(frame.bus.clone(), output_scale.to_bits())).copied()
    }

    /// Finds that unit out, for the clicks that come later.
    pub(crate) async fn learns_scale(&self, scene: &Scene, wm: &WmState) {
        let (Some(frame), Some(win)) = (&scene.frame, wm.windows.iter().find(|w| w.id == scene.window_id)) else { return };
        let scale = output_scale(wm, win);
        if self.known_scale(frame, scale).await.is_none()
            && let Ok(conn) = self.connection().await
        {
            let _ = tokio::time::timeout(BUILD_TIMEOUT, self.hit_scale(&conn, scene, scale)).await;
        }
    }

    /// Unit an app expects in a hit test. On a scaled monitor Firefox and Chromium want the question
    /// in device pixels, and answer for another element when it comes in logical ones. Other
    /// toolkits may differ, so ask about elements whose place is known and keep the unit that
    /// finds them.
    async fn hit_scale(&self, conn: &zbus::Connection, scene: &Scene, output_scale: f64) -> f64 {
        const SAMPLES: usize = 12;
        let (Some(frame), Some(mapping)) = (&scene.frame, scene.mapping) else { return 1.0 };
        if output_scale == 1.0 {
            return 1.0;
        }
        let key = (frame.bus.clone(), output_scale.to_bits());
        if let Some(known) = self.inner.lock().await.hit_scales.get(&key) {
            return *known;
        }
        let visible: Vec<&Element> = scene.elements.iter().filter(|e| !e.offscreen).collect();
        let sample: Vec<Element> =
            visible.iter().step_by(visible.len() / SAMPLES + 1).map(|e| (*e).clone()).collect();
        let (logical, device) = tokio::join!(
            count_hits(conn, frame, &sample, mapping, 1.0),
            count_hits(conn, frame, &sample, mapping, output_scale),
        );
        let unit = if device > logical { output_scale } else { 1.0 };
        crate::trace::emit(
            "hit_scale.measured",
            json!({ "app": scene.app_id, "asked": sample.len(), "logical": logical, "device": device, "unit": unit }),
        );
        // Too few answers, as in a page still loading, are not worth remembering.
        if logical.max(device) >= 3 {
            self.inner.lock().await.hit_scales.insert(key, unit);
        }
        unit
    }

    /// Where the marks are now, in logical pixels of the window.
    pub async fn positions(&self, marks: &[Mark]) -> Vec<Option<(f64, f64)>> {
        let Ok(conn) = self.connection().await else { return vec![None; marks.len()] };
        let looks = marks.iter().cloned().map(|mark| {
            let conn = conn.clone();
            async move {
                let (x, y, ..) = extents(&conn, &mark.obj).await?;
                Some((f64::from(x) / mark.unit, f64::from(y) / mark.unit))
            }
        });
        join_all(looks).await
    }

    /// Moves the keyboard focus to an element without clicking, and returns whether the app says it did. `Err`: it was not
    /// asked, and why.
    pub async fn focus(&self, element: &Element, way: &Admitted) -> Result<bool, String> {
        let Ok(conn) = self.connection().await else { return Ok(false) };
        let reply = way.clear().await?.touch(call(&conn, &element.obj, COMPONENT, "GrabFocus", &())).await?;
        Ok(reply.is_some_and(|r| r.body().deserialize::<bool>().unwrap_or(false)))
    }

    /// What may take the keyboard from a button in the page that `win` shows, looked for right now.
    pub(crate) async fn exits(&self, win: &WmWindow, wm: &WmState) -> Result<Exits, NoExit> {
        #[cfg(test)]
        if tests::TAKES.with_borrow(Option::is_some) {
            return Ok(Exits { window: None, bar: tokio::sync::OnceCell::new() });
        }
        let conn = self.connection().await.map_err(|_| NoExit::NotThere)?;
        let frame = find_frame(&conn, win, wm).await.ok().flatten().ok_or(NoExit::NotThere)?;
        let (toolkit, page) = tokio::join!(toolkit(&conn, &frame), outer_page(&conn, &frame));
        match toolkit.as_deref() {
            Some("Chromium") => Ok(Exits { window: Some((conn, frame, page.ok_or(NoExit::NotThere)?)), bar: tokio::sync::OnceCell::new() }),
            Some(name) if !name.is_empty() => Err(NoExit::Another),
            _ => Err(NoExit::NotThere),
        }
    }

    /// Whether what a button opens is open.
    pub(crate) async fn is_open(&self, element: &Element) -> Option<bool> {
        Some(self.states_of(element).await? >> STATE_EXPANDED & 1 == 1)
    }

    /// Whether it has the keyboard, as a button does right after a click on it.
    pub(crate) async fn is_focused(&self, element: &Element) -> Option<bool> {
        Some(self.states_of(element).await? >> STATE_FOCUSED & 1 == 1)
    }

    async fn states_of(&self, element: &Element) -> Option<u64> {
        read_states(&self.connection().await.ok()?, &element.obj).await
    }

    /// What a text field holds right now. `None` when the app does not say, or when the content
    /// is rich (embedded objects) and cannot be compared as plain text.
    pub async fn read_text(&self, element: &Element) -> Option<String> {
        self.whole_text(&element.obj).await
    }

    async fn whole_text(&self, field: &ObjRef) -> Option<String> {
        #[cfg(test)]
        if let Some(shown) = tests::field_reading() {
            return shown;
        }
        let conn = self.connection().await.ok()?;
        let reply = call_for(TEXT_CALL_TIMEOUT, &conn, field, TEXT, "GetText", &(0i32, -1i32)).await?;
        let text: String = reply.body().deserialize().ok()?;
        (!text.contains('\u{fffc}')).then_some(text)
    }

    /// The words of the page in the window in front, in their order. `None` when the app does not tell. It is read by nobody but the
    /// direct Dive, which gives it to the model.
    pub(crate) async fn page_says(&self, wm: &WmState) -> Option<String> {
        const MOST: usize = 200;
        const LETTERS: usize = 4000;
        #[cfg(test)]
        if !self.has_app().await {
            return None;
        }
        let win = crate::daemon::in_front(wm)?;
        let conn = self.connection().await.ok()?;
        let frame = find_frame(&conn, win, wm).await.ok()??;
        let page = matches(&conn, &frame, DOCUMENT_ROLES.iter().copied(), STATE_SHOWING).await?.into_iter().next()?;
        let words = matches(&conn, &page, WORD_ROLES.iter().copied(), STATE_SHOWING).await?;
        let said = join_all(words.iter().take(MOST).map(|obj| said_by(&conn, obj))).await;
        let mut all: Vec<String> = Vec::new();
        for said in said.into_iter().flatten() {
            // One that holds others has a mark in the place of each, and they are listed by themselves.
            let said = said.split('\u{fffc}').map(str::trim).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
            if !said.is_empty() && all.last() != Some(&said) {
                all.push(said);
            }
        }
        Some(all.join("\n").chars().take(LETTERS).collect())
    }

    /// The address of the page in each window of a browser, by the id of the window. One that does not tell in [`PAGES_IN`] is not in it, and
    /// neither is one of two windows with the same title: the page of one is never taken for that of the other.
    pub(crate) async fn addresses_now(&self, wm: &WmState) -> HashMap<String, String> {
        let browsers: Vec<&WmWindow> = wm.windows.iter().filter(|w| is_browser(&w.app_id)).collect();
        #[cfg(test)]
        if let Some(told) = tests::PAGE.with_borrow(Option::is_some).then(|| browsers.iter().filter_map(|w| Some((w.id.clone(), tests::page(w)?.address))).collect()) {
            return told;
        }
        if browsers.is_empty() {
            return HashMap::new();
        }
        let until = tokio::time::Instant::now() + PAGES_IN;
        let find = async {
            let conn = self.connection().await.ok()?;
            let apps = children(&conn, &ObjRef { bus: REGISTRY.into(), path: ROOT.into() }).await;
            let told = apps.iter().map(|app| tokio::time::timeout(FRAMES_IN, frames_of(&conn, app)));
            Some((join_all(told).await.into_iter().flatten().flatten().collect::<Vec<_>>(), conn.clone()))
        };
        let Ok(Some((frames, conn))) = tokio::time::timeout_at(until, find).await else { return HashMap::new() };
        let (frames, conn) = (&frames, &conn);
        let looks = browsers.into_iter().map(|win| async move {
            let title = win.title.trim();
            let mut called = frames.iter().filter(|(_, name)| name == title);
            let frame = called.next().filter(|_| !title.is_empty() && called.next().is_none())?;
            let is_alone = !wm.windows.iter().any(|w| w.id != win.id && w.title.trim() == title);
            let page = tokio::time::timeout_at(until, page_of(conn, &frame.0, false)).await.ok()?;
            Some((win.id.clone(), page.filter(|_| is_alone)?.address))
        });
        join_all(looks).await.into_iter().flatten().collect()
    }

    /// What `win`, the window in front, shows. `None` for an app that tells nothing of itself, or not in time.
    pub(crate) async fn olha(&self, win: &WmWindow, wm: &WmState) -> Option<Olhar> {
        #[cfg(test)]
        if let Some(said) = tests::olhar(&win.id) {
            return said;
        }
        #[cfg(test)]
        if !self.has_app().await {
            let page = if tests::PAGE.with_borrow(Option::is_some) { tests::page(win).map(|page| page.address) } else { None };
            return Some(tests::mostra(&win.id, page.as_deref(), Some(&tests::campo()), &[]));
        }
        let look = async {
            let conn = self.connection().await.ok()?;
            let frame = find_frame(&conn, win, wm).await.ok()??;
            olhar_de(&conn, &frame, is_browser(&win.app_id)).await
        };
        tokio::time::timeout(PAGES_IN * 2, look).await.ok()?
    }

    /// The same window once more, which does not have to be found again.
    pub(crate) async fn olha_de_novo(&self, was: &Olhar) -> Option<Olhar> {
        #[cfg(test)]
        if let Some(said) = tests::olhar(&was.frame.path) {
            if let Some(takes) = tests::LOOKS_FOR.get() {
                tokio::time::sleep(takes).await;
            }
            return said;
        }
        #[cfg(test)]
        if !self.has_app().await {
            return Some(was.clone());
        }
        let conn = self.connection().await.ok()?;
        tokio::time::timeout(PAGES_IN, olhar_de(&conn, &was.frame, was.is_browser)).await.ok()?
    }

    /// The least of that, for right before a key that acts as it goes down: whether nothing came up since `was`, and the keyboard is where it was.
    pub(crate) async fn is_as_it_was(&self, was: &Olhar) -> Option<bool> {
        #[cfg(test)]
        if let Some(said) = tests::LAST_LOOK.with_borrow(|look| look.as_ref().map(|look| look())) {
            return said;
        }
        #[cfg(test)]
        if !self.has_app().await {
            return Some(true);
        }
        let conn = self.connection().await.ok()?;
        tokio::time::timeout(PAGES_IN, is_as_it_was(&conn, was)).await.ok()?
    }

    /// Whether the browser in `win` tells what is on a page of it, and not only that there is one.
    pub(crate) async fn tells_of_its_page(&self, win: &WmWindow, wm: &WmState) -> bool {
        #[cfg(test)]
        if !self.has_app().await {
            return tests::PAGE_IN.get().is_none_or(|id| id == win.id) && tests::TELLS.with_borrow(|tells| tells.as_ref().is_none_or(|tells| tells()));
        }
        let look = async {
            let conn = self.connection().await.ok()?;
            let frame = find_frame(&conn, win, wm).await.ok()??;
            let pages = matches(&conn, &frame, DOCUMENT_ROLES.iter().copied(), STATE_SHOWING).await?;
            let fills = join_all(pages.iter().map(|page| async {
                let (name, address, kids) = tokio::join!(property(&conn, page, "Name"), address(&conn, page), children(&conn, page));
                // A panel of the browser is a document too.
                !kids.is_empty() && !is_of_the_bar(&name.unwrap_or_default(), address.as_deref())
            }));
            Some(fills.await.into_iter().any(|fills| fills))
        };
        tokio::time::timeout(PAGES_IN * 2, look).await.ok().flatten().unwrap_or(false)
    }

    /// Whether the browser in `win` has a bar for the address, by what it tells right now. `None` when it tells nothing.
    pub(crate) async fn has_a_bar(&self, win: &WmWindow, wm: &WmState) -> Option<bool> {
        #[cfg(test)]
        if let Some(said) = tests::BAR.with_borrow(|bar| bar.as_ref().map(|bar| bar(&win.id))) {
            return said;
        }
        let look = async {
            let conn = self.connection().await.ok()?;
            let frame = find_frame(&conn, win, wm).await.ok()??;
            // A box may have a field for a search, and that is no bar.
            Some(read_role(&conn, &frame).await == Some(ROLE_FRAME) && address_bar(&conn, &frame).await.is_some())
        };
        tokio::time::timeout(PAGES_IN, look).await.ok()?
    }

    /// The page of `win`, the window in front. `None` when it does not tell.
    pub(crate) async fn page_in(&self, win: &WmWindow, wm: &WmState) -> Option<PageNow> {
        #[cfg(test)]
        if tests::PAGE.with_borrow(Option::is_some) {
            return tests::page(win);
        }
        let conn = self.connection().await.ok()?;
        let frame = find_frame(&conn, win, wm).await.ok()??;
        page_of(&conn, &frame, true).await
    }

    /// An element as it is right now: its name, role and state may have changed since it was listed.
    /// `None` when it is gone or does not answer.
    pub async fn read_again(&self, scene: &Scene, element: &Element) -> Option<Element> {
        #[cfg(test)]
        if !self.has_app().await {
            return Some(element.clone());
        }
        let conn = self.connection().await.ok()?;
        match read_element(&conn, element.obj.clone(), element.page, scene.mapping?, Some(element.menu)).await {
            Read::There(now) => Some(Element { id: element.id, ..*now }),
            Read::Asleep | Read::No => None,
        }
    }

    /// Whether `element`, as [`read_again`](Self::read_again) gave it, is what a click at a global
    /// point would hit now.
    pub async fn is_under(&self, scene: &Scene, wm: &WmState, element: &Element, (x, y): (f64, f64)) -> Under {
        if element.offscreen || !element.rect.contains(x, y) {
            return Under::Other;
        }
        let look = async {
            let conn = self.connection().await.ok()?;
            let win = wm.windows.iter().find(|w| w.id == scene.window_id)?;
            let frame = scene.frame.as_ref()?;
            let mapping = WindowMapping::derive(win, extents(&conn, frame).await?)?;
            let hit_scale = self.hit_scale(&conn, scene, output_scale(wm, win)).await;
            let (sx, sy) = mapping.to_surface((x, y), hit_scale);
            Some(match hit_test(&conn, frame, element, sx, sy).await {
                HitTest::Same => Under::It,
                HitTest::Other(_) => Under::Other,
                HitTest::Unknown => Under::Untold,
            })
        };
        tokio::time::timeout(AROUND_TIMEOUT, look).await.ok().flatten().unwrap_or(Under::Untold)
    }

    /// Where a link goes, and whether that is on the site of the page it is in. `None` when it does
    /// not say.
    pub async fn link_of(&self, element: &Element) -> Option<(String, bool)> {
        let conn = self.connection().await.ok()?;
        let look = async {
            let reply = call(&conn, &element.obj, HYPERLINK, "GetURI", &(0i32,)).await?;
            let to: String = reply.body().deserialize().ok()?;
            let mut up = parent(&conn, &element.obj).await?;
            for _ in 0..64 {
                if DOCUMENT_ROLES.contains(&read_role(&conn, &up).await?) {
                    // Without the address of the page nobody knows which site it is.
                    let from = address(&conn, &up).await?;
                    let Some(site) = site_of(&to) else { return Some((to, false)) };
                    let same = site_of(&from) == Some(site);
                    return Some((to, same));
                }
                up = parent(&conn, &up).await?;
            }
            None
        };
        tokio::time::timeout(AROUND_TIMEOUT, look).await.ok().flatten()
    }

    /// What the dialog around an element says, or without one what stands next to it. For a decision
    /// and nothing else: it may be private, so it goes to no model and no trace. `None` when the app
    /// did not answer in time.
    pub async fn text_around(&self, element: &Element) -> Option<Surroundings> {
        let conn = self.connection().await.ok()?;
        tokio::time::timeout(AROUND_TIMEOUT, text_around(&conn, &element.obj)).await.ok().flatten()
    }

    /// What stands in the line of each of `elements`, of those that told within `most`. It is only compared.
    pub(crate) async fn lines_of(&self, elements: &[&Element], most: Duration) -> HashMap<ObjRef, String> {
        #[cfg(test)]
        if let Some(lines) = tests::LINES.with_borrow(|lines| lines.as_ref().map(|lines| elements.iter().filter_map(|e| Some((e.obj.clone(), lines(e)?))).collect())) {
            return lines;
        }
        let by = tokio::time::Instant::now() + most;
        let Ok(conn) = self.connection().await else { return HashMap::new() };
        let conn = &conn;
        let looks = elements.iter().map(|e| async move { Some((e.obj.clone(), tokio::time::timeout_at(by, line_of(conn, e)).await.ok()??)) });
        join_all(looks).await.into_iter().flatten().collect()
    }

    /// The same of `twins`, which are called the same: a line that two of them have tells of neither.
    pub(crate) async fn lines_apart(&self, twins: &[&Element], most: Duration) -> HashMap<ObjRef, String> {
        let mut lines = self.lines_of(twins, most).await;
        let mut count: HashMap<String, usize> = HashMap::new();
        lines.values().for_each(|line| *count.entry(line.clone()).or_default() += 1);
        lines.retain(|_, line| count[line] == 1);
        lines
    }

    /// Whether an element is part of a page. The list of a scene may have missed the page it is in, some
    /// frames down, so what is not known to be in one has to prove that it is not.
    pub async fn in_page(&self, element: &Element) -> bool {
        if element.page.is_some() {
            return true;
        }
        #[cfg(test)]
        if tests::BESIDE.get() {
            return false;
        }
        let Ok(conn) = self.connection().await else { return true };
        let asked = Instant::now();
        let outside = tokio::time::timeout(AROUND_TIMEOUT, is_outside(&conn, &element.obj)).await.unwrap_or(false);
        crate::trace::emit("page.proved", serde_json::json!({ "outside": outside, "us": asked.elapsed().as_micros() as u64 }));
        !outside
    }

    /// The words, the picture or the cell at a global point where nothing is listed that can be pressed. `None` for a
    /// drawing, for a control that does not say its name, and where nobody tells.
    pub async fn words_at(&self, scene: &Scene, wm: &WmState, point: (f64, f64)) -> Option<Element> {
        let look = async {
            let conn = self.connection().await.ok()?;
            let win = wm.windows.iter().find(|w| w.id == scene.window_id)?;
            let frame = scene.frame.as_ref()?;
            let mapping = WindowMapping::derive(win, extents(&conn, frame).await?)?;
            let (sx, sy) = mapping.to_surface(point, self.hit_scale(&conn, scene, output_scale(wm, win)).await);
            let obj = object_at(&conn, frame, sx, sy).await?;
            let own = read_role(&conn, &obj).await?;
            if !SAYS_ROLES.contains(&own) {
                return None;
            }
            let mut up = parent(&conn, &obj).await?;
            for _ in 0..40 {
                let role = read_role(&conn, &up).await?;
                if role == ROLE_FRAME || DOCUMENT_ROLES.contains(&role) {
                    let name = property(&conn, &obj, "Name").await.unwrap_or_default();
                    let name = if name.trim().is_empty() { texts_below(&conn, vec![obj.clone()], &up).await.0.join(" ") } else { name };
                    // A picture without a name may be a button of its own.
                    if name.trim().is_empty() && matches!(own, ROLE_ICON | ROLE_IMAGE) {
                        return None;
                    }
                    let page = scene.elements.iter().find_map(|e| e.page).filter(|_| role != ROLE_FRAME);
                    let states = read_states(&conn, &obj).await?;
                    return Some(Element { id: 0, role: "item", name: name.chars().take(90).collect(), offscreen: false, rect: Rect { x: point.0, y: point.1, w: 1.0, h: 1.0 }, states, obj, page, menu: false });
                }
                // Part of something that is pressed, and was not listed: that one says nothing of itself.
                if role_label(role).is_some_and(|label| label != "text" && label != "item") {
                    return None;
                }
                up = parent(&conn, &up).await?;
            }
            None
        };
        tokio::time::timeout(AROUND_TIMEOUT, look).await.ok().flatten()
    }

    /// How many letters a field holds, without reading them. What is no text in it, such as a paragraph of its own,
    /// counts as one.
    pub async fn letters_in(&self, element: &Element) -> Option<i32> {
        self.letters_of(&element.obj).await
    }

    /// The same of what `olhar` says has the keyboard, when that is one field.
    pub(crate) async fn letters_at(&self, olhar: &Olhar) -> Option<i32> {
        Some(self.parts_at(olhar).await?.iter().fold(0, |all: i32, (_, letters)| all.saturating_add(*letters)))
    }

    /// How many letters each part of that field has that has no other parts in it. An editor has one for each line.
    pub(crate) async fn parts_at(&self, olhar: &Olhar) -> Option<Vec<(ObjRef, i32)>> {
        // Of a password not even that.
        if olhar.foco.iter().any(|has| has.role == ROLE_PASSWORD) {
            return None;
        }
        #[cfg(test)]
        if let Some(letters) = tests::LETTERS.with_borrow(|letters| letters.as_ref().map(|letters| letters())) {
            tests::WALKS.set(tests::WALKS.get() + 1);
            // One that says nothing does not say so.
            return if let Some(letters) = letters { Some(vec![(olhar.campo()?.0, letters)]) } else { std::future::pending().await };
        }
        // One that does not answer may hold any number.
        const MOST: usize = 400;
        let conn = &self.connection().await.ok()?;
        let (mut level, mut read, mut all) = (vec![olhar.campo()?.0], 0, Vec::new());
        while !level.is_empty() {
            read += level.len();
            if read > MOST {
                return None;
            }
            let looks = level.into_iter().map(|obj| async move {
                let (letters, kids) = tokio::join!(self.letters_of(&obj), call(conn, &obj, ACCESSIBLE, "GetChildren", &()));
                (obj, letters, kids)
            });
            let answers = join_all(looks).await;
            level = Vec::new();
            for (obj, letters, kids) in answers {
                let kids = to_refs(kids?.body().deserialize::<Vec<(String, OwnedObjectPath)>>().ok()?);
                if kids.is_empty() {
                    all.push((obj, letters?));
                }
                level.extend(kids);
            }
        }
        Some(all)
    }

    /// What that field holds, in the order it is read, with nothing for a picture in it.
    pub(crate) async fn text_at(&self, olhar: &Olhar) -> Option<String> {
        if olhar.foco.iter().any(|has| has.role == ROLE_PASSWORD) {
            return None;
        }
        self.text_in(&olhar.campo()?.0).await
    }

    /// The same of one that is known to be no password.
    pub(crate) async fn text_in(&self, field: &ObjRef) -> Option<String> {
        const MOST: usize = 400;
        const DEEP: usize = 40;
        #[cfg(test)]
        if let Some(says) = tests::SAYS.with_borrow(|says| says.as_ref().map(|says| says())).or_else(|| tests::LETTERS.with_borrow(Option::is_some).then_some(None)) {
            return says;
        }
        let conn = self.connection().await.ok()?;
        text_of(&conn, field.clone(), &std::sync::atomic::AtomicUsize::new(MOST), DEEP).await
    }

    /// What `field`, which is no password, holds, and whether it says so only as a whole and not by its parts. `way`: how it said it before, for
    /// the two are not the same letter by letter.
    pub(crate) async fn what_it_holds(&self, field: &ObjRef, way: Option<bool>) -> Option<(String, bool)> {
        #[cfg(test)]
        if let Some(said) = tests::OTHERS.with_borrow(|others| others.as_ref().and_then(|others| others(field))) {
            return said.map(|says| (says, false));
        }
        if way != Some(true)
            && let Some(says) = self.text_in(field).await
        {
            return Some((says, false));
        }
        if way == Some(false) { None } else { self.whole_text(field).await.map(|says| (says, true)) }
    }

    /// The fields of the window of `olhar`. `None` when it does not tell.
    pub(crate) async fn fields_of(&self, olhar: &Olhar) -> Option<Campos> {
        const LISTS_IN: Duration = Duration::from_millis(400);
        #[cfg(test)]
        if let Some(said) = tests::FIELDS.with_borrow(|fields| fields.as_ref().map(|fields| fields())) {
            return said;
        }
        #[cfg(test)]
        if !self.has_app().await {
            return Some(Campos { all: Vec::new(), is_all: true });
        }
        let conn = self.connection().await.ok()?;
        tokio::time::timeout(LISTS_IN, fields_in(&conn, &olhar.frame, olhar.is_browser)).await.ok()?
    }

    /// Whether anybody may be asked what a field holds: most tests have no app.
    pub(crate) async fn tells_of_fields(&self) -> bool {
        #[cfg(test)]
        if !self.has_app().await {
            return tests::SAYS.with_borrow(Option::is_some) || tests::FIELDS.with_borrow(Option::is_some);
        }
        true
    }

    /// Whether the next letter goes behind all that this field holds, and takes the place of nothing. Where it would not, the caret is put there.
    pub(crate) async fn caret_at_the_end(&self, olhar: &Olhar) -> bool {
        const MOVES_IN: Duration = Duration::from_millis(150);
        #[cfg(test)]
        if let Some(is) = tests::CARET.get() {
            return is;
        }
        let looks = async {
            let conn = self.connection().await.ok()?;
            let field = olhar.campo()?.0;
            // The last part is the one that the caret is in, where a field is made of some.
            let last = self.parts_at(olhar).await?.last()?.0.clone();
            let mut was_put = false;
            loop {
                let picked = call(&conn, &field, TEXT, "GetNSelections", &()).await?.body().deserialize::<i32>().ok()?;
                let is_at_the_end = async |obj: &ObjRef| Some(number(&conn, obj, "CaretOffset").await? == self.letters_of(obj).await?);
                if picked == 0 && (is_at_the_end(&field).await? || last != field && is_at_the_end(&last).await?) {
                    return Some(true);
                }
                if !std::mem::replace(&mut was_put, true) {
                    let end = self.letters_of(&last).await?;
                    call(&conn, &last, TEXT, "SetCaretOffset", &(end,)).await?;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(MOVES_IN, looks).await.ok().flatten().unwrap_or(false)
    }

    /// Whether anybody may be asked where a caret is: most tests have no app.
    pub(crate) async fn tells_of_carets(&self) -> bool {
        #[cfg(test)]
        if !self.has_app().await {
            return tests::CURSOR.with_borrow(Option::is_some);
        }
        true
    }

    /// The caret in that field, with the few letters before it, in each part that it is in: a paragraph, and what holds that. Where something is
    /// selected, as what a bar adds to what is typed, it is where that begins. Nothing of a password, and nothing where the field does not tell.
    pub(crate) async fn before_the_caret(&self, olhar: &Olhar) -> Vec<Caret> {
        self.so_many_before_the_caret(olhar, 16).await
    }

    /// The same with so many `letters`, or as many as there are.
    pub(crate) async fn so_many_before_the_caret(&self, olhar: &Olhar, letters: i32) -> Vec<Caret> {
        const MOST: usize = 1000;
        let Some((field, _name)) = olhar.campo().filter(|_| olhar.foco.iter().all(|has| has.role != ROLE_PASSWORD)) else { return Vec::new() };
        #[cfg(test)]
        if let Some(says) = tests::CURSOR.with_borrow(|says| says.as_ref().map(|says| says(&_name))) {
            return says.map(|(caret, says)| Caret { obj: field, caret, says }).into_iter().collect();
        }
        let Ok(conn) = self.connection().await else { return Vec::new() };
        let conn = &conn;
        let (mut level, mut read, mut all) = (vec![field], 0, Vec::new());
        while !level.is_empty() && read < MOST {
            read += level.len();
            let looks = level.into_iter().map(|obj| async move {
                let selection = async { call(conn, &obj, TEXT, "GetSelection", &(0i32,)).await?.body().deserialize::<(i32, i32)>().ok() };
                let (caret, selected, kids) = tokio::join!(number(conn, &obj, "CaretOffset"), selection, call(conn, &obj, ACCESSIBLE, "GetChildren", &()));
                let caret = caret.filter(|caret| *caret >= 0);
                let at = caret.map(|caret| selected.filter(|(from, to)| *from >= 0 && from < to).map_or(caret, |(from, _)| from));
                let says = match at {
                    Some(at @ 1..) => call(conn, &obj, TEXT, "GetText", &((at - letters).max(0), at)).await.and_then(|says| says.body().deserialize::<String>().ok()),
                    Some(_) => Some(String::new()),
                    None => None,
                };
                let kids = kids.and_then(|kids| kids.body().deserialize::<Vec<(String, OwnedObjectPath)>>().ok());
                (at.zip(says).map(|(caret, says)| Caret { obj, caret, says }), kids)
            });
            let answers = join_all(looks).await;
            // What holds the part with the caret has it as well. The field itself may not say so.
            let is_first = read == 1;
            level = answers.iter().filter(|(caret, _)| caret.is_some() || is_first).filter_map(|(_, kids)| kids.clone()).flat_map(to_refs).collect();
            all.extend(answers.into_iter().filter_map(|(caret, _)| caret));
        }
        all
    }

    pub(crate) async fn letters_of(&self, obj: &ObjRef) -> Option<i32> {
        #[cfg(test)]
        if let Some(letters) = tests::LETTERS.with_borrow(|letters| letters.as_ref().map(|letters| letters())) {
            tests::PARTS.set(tests::PARTS.get() + 1);
            return if letters.is_some() { letters } else { std::future::pending().await };
        }
        let conn = self.connection().await.ok()?;
        let reply = call(&conn, obj, "org.freedesktop.DBus.Properties", "Get", &(TEXT, "CharacterCount")).await?;
        let value: OwnedValue = reply.body().deserialize().ok()?;
        i32::try_from(value).ok()
    }

    /// Whether the page marks an element as one that destroys something: the class says it in the words of who made
    /// the page, whatever language it is shown in.
    pub async fn is_marked_dangerous(&self, element: &Element) -> bool {
        const MARKS: &[&str] = &["danger", "destructive", "critical"];
        let look = async {
            let conn = self.connection().await.ok()?;
            let class = attributes(&conn, &element.obj).await?.get("class")?.to_lowercase();
            Some(class.split(|c: char| !c.is_alphanumeric()).any(|word| MARKS.contains(&word)))
        };
        tokio::time::timeout(AROUND_TIMEOUT, look).await.ok().flatten().unwrap_or(false)
    }

    /// Whether this is the field of a terminal, one inside a page too.
    pub async fn terminal(&self, element: &Element) -> Terminal {
        #[cfg(test)]
        if let Some(is) = tests::TERMINAL.get() {
            return is;
        }
        let Ok(conn) = self.connection().await else { return Terminal::Untold };
        tokio::time::timeout(AROUND_TIMEOUT, terminal_at(&conn, &element.obj)).await.unwrap_or(Terminal::Untold)
    }

    /// Whether a text with line breaks may go to this field: it is of no terminal for sure, and is known to be wide enough to read in.
    pub(crate) async fn takes_lines(&self, element: &Element) -> bool {
        self.terminal(element).await == Terminal::No && is_small(self.width_of(element).await) == Some(false)
    }

    async fn width_of(&self, element: &Element) -> Option<i32> {
        #[cfg(test)]
        if tests::TERMINAL.get().is_some() {
            return tests::WIDTH.get();
        }
        let conn = self.connection().await.ok()?;
        tokio::time::timeout(AROUND_TIMEOUT, extents(&conn, &element.obj)).await.ok().flatten().map(|(_, _, width, _)| width)
    }

    /// Whether this is a cell of a notebook, where Shift+Enter runs the code. Editors that are no notebook
    /// count too: nobody can tell from the outside.
    pub async fn runs_code(&self, element: &Element) -> bool {
        const EDITORS: &[&str] = &["jp-", "codemirror", "cm-content", "cm-editor", "monaco", "ace_", "notebook"];
        let look = async {
            let conn = self.connection().await.ok()?;
            let mut at = element.obj.clone();
            for _ in 0..6 {
                let marks = attributes(&conn, &at).await.unwrap_or_default();
                let class = marks.get("class").map(|class| class.to_lowercase()).unwrap_or_default();
                if class.split_whitespace().any(|c| EDITORS.iter().any(|editor| c.starts_with(editor))) {
                    return Some(true);
                }
                at = parent(&conn, &at).await?;
            }
            Some(false)
        };
        tokio::time::timeout(AROUND_TIMEOUT, look).await.ok().flatten().unwrap_or(false)
    }

    /// Whether a field with this state is a terminal, in the window of `scene` or in one of its pages.
    /// It does not have to be listed: the one of xterm.js is too small.
    pub async fn terminal_in(&self, scene: &Scene, state: u32) -> Terminal {
        let look = async {
            let conn = self.connection().await.ok()?;
            let mut places = vec![scene.frame.clone()?];
            let mut known = Terminal::No;
            for _ in 0..5 {
                let asked = places.iter().map(|place| async {
                    let fields = matches(&conn, place, TERMINAL_FIELDS.iter().copied(), state);
                    tokio::join!(fields, matches(&conn, place, DOCUMENT_ROLES.iter().copied(), STATE_SHOWING))
                });
                let mut below = Vec::new();
                for (fields, pages) in join_all(asked).await {
                    // An app without this search says nothing about what it did not list.
                    let Some(fields) = fields else { known = Terminal::Untold; continue };
                    for found in join_all(fields.iter().map(|field| terminal_at(&conn, field))).await {
                        match found {
                            Terminal::Yes => return Some(Terminal::Yes),
                            Terminal::Untold => known = Terminal::Untold,
                            Terminal::No => {}
                        }
                    }
                    // A frame that did not answer may hold one.
                    let Some(pages) = pages else { known = Terminal::Untold; continue };
                    below.extend(pages.into_iter().filter(|page| !places.contains(page)));
                }
                if below.is_empty() {
                    return Some(known);
                }
                places = below;
            }
            Some(Terminal::Untold)
        };
        tokio::time::timeout(AROUND_TIMEOUT, look).await.ok().flatten().unwrap_or(Terminal::Untold)
    }

    /// Whether there is a field for a password anywhere in the window of `scene`, out of sight and in its pages too. `None` unless
    /// all of it was read.
    pub async fn password_in(&self, scene: &Scene) -> Option<bool> {
        let look = async {
            let conn = self.connection().await.ok()?;
            let frame = scene.frame.clone()?;
            let search = |place: ObjRef| {
                let conn = &conn;
                async move { tokio::join!(matches(conn, &place, [ROLE_PASSWORD].into_iter(), STATE_VISIBLE), matches(conn, &place, DOCUMENT_ROLES.iter().copied(), STATE_VISIBLE)) }
            };
            let (first, pages) = search(frame.clone()).await;
            let Some(first) = first else { return password_below(&conn, frame).await };
            if !first.is_empty() {
                return Some(true);
            }
            // Searches stop at the border of a document, as those for the list.
            let mut seen = HashSet::from([frame]);
            let mut pending: Vec<ObjRef> = pages?.into_iter().filter(|page| seen.insert(page.clone())).collect();
            for _ in 0..6 {
                if pending.is_empty() {
                    return Some(false);
                }
                let mut below = Vec::new();
                for (fields, pages) in join_all(pending.drain(..).map(search)).await {
                    if !fields?.is_empty() {
                        return Some(true);
                    }
                    below.extend(pages?);
                }
                pending = below.into_iter().filter(|page| seen.insert(page.clone())).collect();
            }
            None
        };
        tokio::time::timeout(AROUND_TIMEOUT, look).await.ok().flatten()
    }

    /// Whether a field is the editor of a cell. One that nobody can tell of may be.
    pub async fn in_a_table(&self, element: &Element) -> bool {
        #[cfg(test)]
        if let Some(table) = tests::TABLE.get() {
            return table;
        }
        /// Cells, tables, and the tree of a file manager.
        const TABLES: &[u32] = &[55, 56, 65, 66];
        let find = async {
            let conn = self.connection().await.ok()?;
            let mut at = element.obj.clone();
            for _ in 0..4 {
                at = parent(&conn, &at).await?;
                if TABLES.contains(&read_role(&conn, &at).await?) {
                    return Some(true);
                }
            }
            Some(false)
        };
        tokio::time::timeout(Duration::from_millis(200), find).await.ok().flatten().unwrap_or(true)
    }

    /// What the page in the window of `scene` is about.
    pub async fn about(&self, scene: &Scene) -> About {
        #[cfg(test)]
        if let Some(about) = tests::ABOUT.with_borrow(Clone::clone) {
            return about;
        }
        const HEADING: &[u32] = &[83];
        const MOST: usize = 12;
        let find = async {
            let conn = self.connection().await.ok()?;
            let frame = scene.frame.clone()?;
            // The page itself, and not what is framed in it.
            let page = matches(&conn, &frame, DOCUMENT_ROLES.iter().copied(), STATE_SHOWING).await?.into_iter().next()?;
            // Firefox and Chromium call it by names of their own.
            let called = |name: &'static str| {
                let (conn, page) = (&conn, &page);
                async move {
                    let reply = call(conn, page, "org.a11y.atspi.Document", "GetAttributeValue", &(name,)).await?;
                    reply.body().deserialize::<String>().ok().filter(|address| !address.is_empty())
                }
            };
            let address = async {
                let (firefox, chromium) = tokio::join!(called("DocURL"), called("URI"));
                firefox.or(chromium)
            };
            let headings = async {
                let found = matches(&conn, &page, HEADING.iter().copied(), STATE_SHOWING).await.unwrap_or_default();
                let read = found.iter().take(MOST).map(|obj| async {
                    let level = async {
                        let reply = call(&conn, obj, ACCESSIBLE, "GetAttributes", &()).await?;
                        reply.body().deserialize::<HashMap<String, String>>().ok()?.get("level")?.parse::<u32>().ok()
                    };
                    let (level, name) = tokio::join!(level, property(&conn, obj, "Name"));
                    Some((level.unwrap_or(9), name.filter(|name| !name.trim().is_empty())?))
                });
                // The first of the highest.
                join_all(read).await.into_iter().flatten().min_by_key(|(level, _)| *level).map(|(_, name)| name)
            };
            let (address, heading) = tokio::join!(address, headings);
            Some(About { address, heading })
        };
        tokio::time::timeout(WORDS_TIMEOUT, find).await.ok().flatten().unwrap_or_default()
    }

    /// Which texts and notices the window of `scene` shows, and what its notices say: the others are not read. `None`
    /// when the app does not tell, or shows more than it lists.
    pub async fn words_shown(&self, scene: &Scene) -> Option<WordsShown> {
        #[cfg(test)]
        if let Some(words) = tests::words() {
            let notices = words.iter().filter(|words| words.notice).map(|words| (words.obj.clone(), Some(words.said.clone()))).collect();
            return Some(WordsShown { all: words.into_iter().map(|words| words.obj).collect(), notices });
        }
        let conn = self.connection().await.ok()?;
        let frame = scene.frame.clone()?;
        let find = async {
            let (mut seen, mut level) = (HashSet::from([frame.clone()]), vec![frame]);
            let (mut all, mut notices) = (HashSet::new(), Vec::new());
            // Searches stop at document borders, as in `find_interactive`.
            for _ in 0..4 {
                let of = |roles: &'static [u32]| join_all(level.iter().map(|page| matches(&conn, page, roles.iter().copied(), STATE_SHOWING)).collect::<Vec<_>>());
                let (words, told, pages) = tokio::join!(of(WORD_ROLES), of(NOTICE_ROLES), of(DOCUMENT_ROLES));
                for words in words {
                    all.extend(words.filter(|words| words.len() < MAX_MATCHES as usize)?);
                }
                for told in told {
                    notices.extend(told?);
                }
                level = pages.into_iter().flatten().flatten().filter(|page| seen.insert(page.clone())).collect();
                if level.is_empty() {
                    notices.truncate(MAX_NEW_WORDS);
                    let said = join_all(notices.iter().map(|obj| said_by(&conn, obj))).await;
                    all.extend(notices.iter().cloned());
                    return Some(WordsShown { all, notices: notices.into_iter().zip(said).collect() });
                }
            }
            None
        };
        tokio::time::timeout(WORDS_TIMEOUT, find).await.ok().flatten()
    }

    /// What the window says that was not in `before`, and every notice and status that is there. `None` when nobody
    /// can tell.
    pub async fn words_since(&self, scene: &Scene, before: &WordsShown) -> Option<Vec<Words>> {
        #[cfg(test)]
        if let Some(words) = tests::words() {
            let stood = |words: &Words| before.all.contains(&words.obj) && !words.notice;
            let new = words.into_iter().filter(|words| !stood(words));
            return Some(new.map(|words| Words { before: before.notices.get(&words.obj).cloned().flatten(), ..words }).collect());
        }
        let now = self.words_shown(scene).await?;
        let new: Vec<ObjRef> = now.all.into_iter().filter(|obj| !before.all.contains(obj) && !now.notices.contains_key(obj)).collect();
        if new.len() > MAX_NEW_WORDS {
            return None;
        }
        let conn = self.connection().await.ok()?;
        let read = join_all(new.into_iter().map(|obj| words_of(&conn, obj)));
        let mut out: Vec<Words> = tokio::time::timeout(WORDS_TIMEOUT, read).await.ok()?.into_iter().collect::<Option<_>>()?;
        for (obj, said) in now.notices {
            let stood = before.notices.get(&obj);
            // One that never could be read is in the way of nothing.
            if said.is_none() && stood != Some(&None) {
                return None;
            }
            out.push(Words { obj, notice: true, before: stood.cloned().flatten(), said: said.unwrap_or_default() });
        }
        Some(out)
    }

    /// Addresses of the documents around an element, the innermost first. `None` when one of them says
    /// that it has none, or the way up ends early. An app that does not answer at all is an error: what
    /// it is showing may be another page by now.
    pub async fn addresses(&self, element: &Element) -> Result<Option<Vec<String>>, NoAnswer> {
        #[cfg(test)]
        if let Some(address) = tests::ADDRESS.get() {
            return Ok(Some(vec![address.into()]));
        }
        tokio::time::timeout(ADDRESS_TIMEOUT, self.addresses_up(element)).await.unwrap_or(Err(NoAnswer))
    }

    async fn addresses_up(&self, element: &Element) -> Result<Option<Vec<String>>, NoAnswer> {
        let conn = self.connection().await.map_err(|_| NoAnswer)?;
        let mut at = element.obj.clone();
        let mut found = Vec::new();
        for _ in 0..128 {
            let Some(role) = answered(read_role(&conn, &at)).await? else { return Ok(None) };
            if DOCUMENT_ROLES.contains(&role) {
                let Some(address) = answered(address_of(&conn, &at)).await? else { return Ok(None) };
                found.push(address);
            }
            at = match answered(parent(&conn, &at)).await? {
                Some(up) if up != at && !up.path.ends_with("/null") && !up.path.ends_with("/root") => up,
                Some(_) => return Ok(Some(found)),
                None => return Ok(None),
            };
        }
        Ok(None)
    }

    /// Waits until the element owns keyboard focus, so text never lands in the wrong field.
    pub async fn wait_focused(&self, element: &Element, timeout: Duration) -> bool {
        #[cfg(test)]
        if tests::FIELD.with_borrow(Option::is_some) {
            return !tests::ELSEWHERE.get();
        }
        let Ok(conn) = self.connection().await else { return false };
        let deadline = Instant::now() + timeout;
        loop {
            if read_states(&conn, &element.obj)
                .await
                .is_some_and(|s| s >> STATE_FOCUSED & 1 == 1)
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// The app was asked and kept silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoAnswer;

/// Tells an app that says no from one that says nothing, which [`call`] gives up on.
async fn answered<T>(look: impl Future<Output = Option<T>>) -> Result<Option<T>, NoAnswer> {
    let asked = Instant::now();
    let found = look.await;
    if found.is_none() && asked.elapsed() >= CALL_TIMEOUT { Err(NoAnswer) } else { Ok(found) }
}

async fn call<B>(conn: &zbus::Connection, obj: &ObjRef, iface: &str, method: &str, body: &B) -> Option<zbus::Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    call_for(CALL_TIMEOUT, conn, obj, iface, method, body).await
}

async fn call_for<B>(
    limit: Duration,
    conn: &zbus::Connection,
    obj: &ObjRef,
    iface: &str,
    method: &str,
    body: &B,
) -> Option<zbus::Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    tokio::time::timeout(
        limit,
        conn.call_method(Some(obj.bus.as_str()), obj.path.as_str(), Some(iface), method, body),
    )
    .await
    .ok()?
    .ok()
}

async fn property(conn: &zbus::Connection, obj: &ObjRef, name: &str) -> Option<String> {
    let reply = call(conn, obj, "org.freedesktop.DBus.Properties", "Get", &(ACCESSIBLE, name)).await?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    String::try_from(value).ok()
}

/// One text, and whether it is in a notice. `None` when it cannot be read, which says nothing of what it is.
async fn words_of(conn: &zbus::Connection, obj: ObjRef) -> Option<Words> {
    let mut role = read_role(conn, &obj).await?;
    let said = said_by(conn, &obj).await?;
    let mut at = obj.clone();
    for _ in 0..4 {
        if NOTICE_ROLES.contains(&role) || DOCUMENT_ROLES.contains(&role) {
            break;
        }
        let Some(above) = parent(conn, &at).await else { break };
        role = read_role(conn, &above).await?;
        at = above;
    }
    Some(Words { obj, notice: NOTICE_ROLES.contains(&role), before: None, said })
}

/// The words of one object: its text and its name, which is all that some have. `None` when it did not answer, and
/// nothing when it did and has neither, as a picture that nobody described.
async fn said_by(conn: &zbus::Connection, obj: &ObjRef) -> Option<String> {
    let (name, reply) = tokio::join!(property(conn, obj, "Name"), call(conn, obj, TEXT, "GetText", &(0i32, -1i32)));
    let text = reply.and_then(|reply| reply.body().deserialize::<String>().ok());
    let holds_text = if text.is_none() && name.as_ref().is_some_and(|name| name.trim().is_empty()) {
        let reply = call(conn, obj, ACCESSIBLE, "GetInterfaces", &()).await?;
        reply.body().deserialize::<Vec<String>>().ok()?.iter().any(|iface| iface == TEXT)
    } else {
        true
    };
    both_words(name, text, holds_text)
}

/// `None` for what was not read. One that `holds_text` has one to read.
fn both_words(name: Option<String>, text: Option<String>, holds_text: bool) -> Option<String> {
    match (name.filter(|name| !name.trim().is_empty()), text) {
        (Some(name), Some(text)) if text.trim() != name.trim() => Some(format!("{name}\n{text}")),
        (Some(name), _) => Some(name),
        (None, None) if !holds_text => Some(String::new()),
        (None, text) => text,
    }
}

async fn children(conn: &zbus::Connection, obj: &ObjRef) -> Vec<ObjRef> {
    let Some(reply) = call(conn, obj, ACCESSIBLE, "GetChildren", &()).await else {
        return Vec::new();
    };
    reply
        .body()
        .deserialize::<Vec<(String, OwnedObjectPath)>>()
        .map(to_refs)
        .unwrap_or_default()
}

fn to_refs(raw: Vec<(String, OwnedObjectPath)>) -> Vec<ObjRef> {
    raw.into_iter()
        .filter(|(_, p)| !p.as_str().ends_with("/null"))
        .map(|(bus, path)| ObjRef { bus, path: path.as_str().to_string() })
        .collect()
}

async fn extents(conn: &zbus::Connection, obj: &ObjRef) -> Option<(i32, i32, i32, i32)> {
    let reply = call(conn, obj, COMPONENT, "GetExtents", &(COORD_WINDOW,)).await?;
    let body = reply.body();
    // Toolkits disagree on whether the rectangle is wrapped in a struct.
    body.deserialize::<((i32, i32, i32, i32),)>()
        .map(|r| r.0)
        .or_else(|_| body.deserialize::<(i32, i32, i32, i32)>())
        .ok()
}

async fn read_states(conn: &zbus::Connection, obj: &ObjRef) -> Option<u64> {
    let reply = call(conn, obj, ACCESSIBLE, "GetState", &()).await?;
    let words: Vec<u32> = reply.body().deserialize().ok()?;
    Some(u64::from(words.first().copied()?) | u64::from(words.get(1).copied().unwrap_or(0)) << 32)
}

/// What takes the keyboard from a button that keeps it, whatever Tab does. No box of a page holds back either of the two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Exit {
    /// The page itself, and nothing in it has the keyboard then.
    Page,
    /// The address bar. It is of the browser, which gives it the keyboard also while the page is busy.
    Bar,
}

impl Exit {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Bar => "bar",
        }
    }
}

/// Why nothing may be asked to take it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoExit {
    /// The app is not told of, or it shows no page: a moment later that may be another matter.
    NotThere,
    /// No Chromium, and nowhere else was it measured (26/12/2026).
    Another,
}

/// One window with both of them.
pub(crate) struct Exits {
    /// The window and its page. `None` in a test that has its own.
    window: Option<(zbus::Connection, ObjRef, ObjRef)>,
    /// Looked for only when the page did not take it, and once.
    bar: tokio::sync::OnceCell<Option<ObjRef>>,
}

impl Exits {
    async fn of(&self, exit: Exit) -> Option<(&zbus::Connection, ObjRef)> {
        let (conn, frame, page) = self.window.as_ref()?;
        let to = match exit {
            Exit::Page => page.clone(),
            Exit::Bar => self.bar.get_or_init(|| address_bar(conn, frame)).await.clone()?,
        };
        Some((conn, to))
    }

    /// Asks `exit` to take the keyboard. Whether the app says that it will, for the keyboard goes there a moment later. `None`: there is no
    /// such thing in the window.
    pub(crate) async fn takes(&self, exit: Exit, clear: Clear) -> Result<Option<bool>, String> {
        #[cfg(test)]
        if let Some(takes) = tests::TAKES.with_borrow(|takes| takes.as_ref().map(|takes| takes(exit))) {
            return if takes == tests::Takes::Mute { std::future::pending().await } else { Ok(takes.says()) };
        }
        let Some((conn, to)) = self.of(exit).await else { return Ok(None) };
        let reply = clear.touch(call(conn, &to, COMPONENT, "GrabFocus", &())).await?;
        Ok(Some(reply.is_some_and(|r| r.body().deserialize::<bool>().unwrap_or(false))))
    }

    /// Whether `exit` has it now, and with that no button does.
    pub(crate) async fn has(&self, exit: Exit) -> bool {
        #[cfg(test)]
        if let Some(has) = tests::HAS.with_borrow(|has| has.as_ref().map(|has| has(exit))) {
            return has;
        }
        let Some((conn, to)) = self.of(exit).await else { return false };
        read_states(conn, &to).await.is_some_and(|states| states >> STATE_FOCUSED & 1 == 1)
    }
}

/// The field for the address in `frame`: the one that is in no page. A window of an installed page has none.
async fn address_bar(conn: &zbus::Connection, frame: &ObjRef) -> Option<ObjRef> {
    const ENTRY: u32 = 79;
    const MOST: usize = 64;
    let fields = matches(conn, frame, [ENTRY].into_iter(), STATE_SHOWING).await?;
    let of_the_browser = |field: ObjRef| async move {
        let mut at = field.clone();
        for _ in 0..MOST_UP {
            at = parent(conn, &at).await?;
            if at == *frame {
                return Some(field);
            }
            if read_role(conn, &at).await.is_none_or(|role| DOCUMENT_ROLES.contains(&role)) {
                return None;
            }
        }
        None
    };
    // The one of the browser is not deep in, and whoever is found first ends it.
    let mut found = std::pin::pin!(stream::iter(fields.into_iter().take(MOST)).map(of_the_browser).buffer_unordered(MOST).filter_map(std::future::ready));
    found.next().await
}

/// The address of a document. Firefox calls it `DocURL`, Chromium `URI`.
async fn address_of(conn: &zbus::Connection, page: &ObjRef) -> Option<String> {
    for name in ["DocURL", "URI"] {
        let reply = call(conn, page, "org.a11y.atspi.Document", "GetAttributeValue", &(name,)).await;
        if let Some(address) = reply.and_then(|r| r.body().deserialize::<String>().ok()).filter(|a| !a.is_empty()) {
            return Some(address);
        }
    }
    None
}

async fn read_role(conn: &zbus::Connection, obj: &ObjRef) -> Option<u32> {
    call(conn, obj, ACCESSIBLE, "GetRole", &()).await?.body().deserialize().ok()
}

/// One of several toplevels with the title of a window.
#[derive(Debug, Clone, Default)]
struct Twin {
    name: String,
    pid: Option<u32>,
    /// It has the size of the window.
    fits: bool,
    /// It says that it is the one in use.
    active: bool,
}

/// Whether a toplevel of `other` may have the size of one of `win` (see [`WindowMapping::derive`]).
fn may_be_taken_for(other: &WmWindow, win: &WmWindow) -> bool {
    (other.width - win.width).abs() <= 162 && (other.height - win.height).abs() <= 244
}

/// An alert, a dialog and the boxes that choose a color, a file or a font.
pub const DIALOG_ROLES: &[u32] = &[2, 9, 16, 19, 22];

/// Which of `found` is `win`, the window in front. `None` while it may be another one: nothing is read then.
/// `same` says of a title whether it counts as the one of `win`.
fn the_one_in_front(found: &[Twin], win: &WmWindow, wm: &WmState, same: impl Fn(&str) -> bool) -> Option<usize> {
    let elsewhere: Vec<&WmWindow> = wm.windows.iter().filter(|w| w.id != win.id).collect();
    let others: Vec<&&WmWindow> = elsewhere.iter().filter(|w| same(w.title.trim())).collect();
    // The process of another window has a tree of that one, whatever it says about being in use.
    let foreign = |pid: u32| pid != win.pid && elsewhere.iter().any(|w| w.pid == pid);
    let mut left: Vec<usize> = (0..found.len())
        .filter(|i| found[*i].fits && !(win.pid != 0 && found[*i].pid.is_some_and(foreign)))
        .collect();
    if win.pid != 0 && left.iter().any(|i| found[*i].pid == Some(win.pid)) {
        left.retain(|i| found[*i].pid == Some(win.pid));
        let rival = others.iter().any(|w| w.pid == win.pid && may_be_taken_for(w, win));
        if left.len() == 1 && !rival {
            return Some(left[0]);
        }
    } else if left.len() == 1 && others.is_empty() {
        // A sandbox may answer for its app, and then no process is the one of the window.
        return Some(left[0]);
    }
    // One of the windows has no tree, and it may be this one.
    if found.len() <= others.len() {
        return None;
    }
    left.retain(|i| found[*i].active);
    if left.len() == 1 { Some(left[0]) } else { None }
}

/// The process behind a name of the accessibility bus.
async fn process_of(conn: &zbus::Connection, bus: &str) -> Option<u32> {
    let daemon = ObjRef { bus: "org.freedesktop.DBus".into(), path: "/org/freedesktop/DBus".into() };
    call(conn, &daemon, "org.freedesktop.DBus", "GetConnectionUnixProcessID", &bus).await?.body().deserialize().ok()
}

/// The page of a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageNow {
    pub(crate) address: String,
    pub(crate) field: Field,
}

/// Where the field is that has the keyboard. A page without one takes letters as commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    /// In the page itself.
    Here,
    /// In a page that is framed in it.
    Framed,
    Nowhere,
    /// Nobody asked, nobody told, or there are several.
    Untold,
}

/// What a window shows, as far as the next act cares.
#[derive(Debug, Clone)]
pub(crate) struct Olhar {
    frame: ObjRef,
    /// The address of the page in a browser.
    pagina: Option<String>,
    is_browser: bool,
    /// What has the keyboard.
    foco: Vec<Foco>,
    /// The boxes and the menus that are open.
    caixas: Vec<Caixa>,
    /// Where all of that was looked for: the pages, and the window last.
    places: Vec<ObjRef>,
}

#[derive(Debug, Clone)]
struct Foco {
    obj: ObjRef,
    role: u32,
    name: String,
    rect: Rect,
    is_field: bool,
    /// It says that it takes more than one line.
    has_lines: bool,
    /// All that it says of itself, for what else is asked about it.
    states: u64,
    /// It was found by the search in a page, which stops at the border of one.
    in_page: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Caixa {
    obj: ObjRef,
    /// An app may use the box of one question for the next one.
    name: String,
    /// And no menu.
    is_box: bool,
    /// Of a list, whether one of its entries is marked. `None`: it is not told.
    marks: Option<bool>,
}

impl Caixa {
    fn is(&self, other: &Self) -> bool {
        (&self.obj, &self.name, self.is_box) == (&other.obj, &other.name, other.is_box)
    }
}

/// What goes out, as far as a list of suggestions below the field cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Toma {
    /// They go to the field whatever is suggested.
    Letras,
    /// It sends what stands in the field, when no entry of the list is marked.
    Enter,
    /// Any other key: it may choose from the list.
    Nada,
    /// It goes to a place, whatever has the keyboard.
    Clique,
}

impl Olhar {
    /// The address of the page, in a browser.
    pub(crate) fn address(&self) -> Option<&str> {
        self.pagina.as_deref()
    }

    /// The one thing of `win` that has the keyboard, as a list with nothing else in it. `None` when nothing has it, or several things: what
    /// that means is for a whole list to tell.
    pub(crate) fn em_cena(&self, win: &WmWindow) -> Option<Scene> {
        let [has] = &self.foco[..] else { return None };
        // By its role alone it may be one that takes a text and does not say so.
        let role = role_label(has.role)?;
        let element = Element {
            id: 0, role, name: has.name.clone(), rect: has.rect, offscreen: false, states: has.states | 1 << STATE_FOCUSED, obj: has.obj.clone(),
            page: has.in_page.then_some(1.0), menu: false,
        };
        Some(Scene { elements: vec![element], note: None, frame: Some(self.frame.clone()), has_page: has.in_page, ..Scene::empty(0, Some(win), "") })
    }

    /// Whether one field that takes a text has the keyboard, and nothing else.
    pub(crate) fn tem_campo(&self) -> bool {
        matches!(&self.foco[..], [Foco { is_field: true, .. }])
    }

    /// That field, and what it is called.
    pub(crate) fn campo(&self) -> Option<(ObjRef, String)> {
        match &self.foco[..] {
            [field @ Foco { is_field: true, .. }] => Some((field.obj.clone(), field.name.clone())),
            _ => None,
        }
    }

    /// The same field, unless it is one of a password.
    pub(crate) fn readable(&self) -> Option<ObjRef> {
        self.campo().filter(|_| self.foco.iter().all(|has| has.role != ROLE_PASSWORD)).map(|(field, _)| field)
    }

    /// Whether the keyboard is in a field of the browser itself, as the one for the address.
    pub(crate) fn writes_beside_the_page(&self) -> bool {
        matches!(&self.foco[..], [Foco { is_field: true, in_page: false, .. }])
    }

    /// The same for one that says that it takes more than one line: a line break is a part of the text there.
    pub(crate) fn tem_linhas(&self) -> bool {
        matches!(&self.foco[..], [Foco { is_field: true, has_lines: true, .. }])
    }

    /// Whether the field `obj` has it, still with this name, and nothing else has.
    pub(crate) fn is_only_in(&self, obj: &ObjRef, name: &str) -> bool {
        let said = |name: &str| name.split_whitespace().collect::<Vec<_>>().join(" ");
        matches!(&self.foco[..], [has] if has.is_field && has.obj == *obj && said(&has.name) == said(name))
    }

    /// Whether another page is there.
    pub(crate) fn is_of_another_page(&self, now: &Self) -> bool {
        self.pagina != now.pagina
    }

    /// A field grows with its text, so its place only has to be about the same.
    pub(crate) fn same_keyboard(&self, now: &Self) -> bool {
        self.foco.len() == now.foco.len()
            && self.foco.iter().zip(&now.foco).all(|(was, now)| (&was.obj, was.role, &was.name) == (&now.obj, now.role, &now.name) && (was.rect == now.rect || was.rect.intersect(&now.rect).is_some()))
    }

    pub(crate) fn is_a_password(&self) -> bool {
        self.foco.iter().any(|has| has.role == ROLE_PASSWORD)
    }

    pub(crate) fn has_a_keyboard(&self) -> bool {
        !self.foco.is_empty()
    }

    /// Whether something that had the keyboard has it still, whatever else has it.
    pub(crate) fn keeps_the_keyboard(&self, now: &Self) -> bool {
        self.foco.iter().any(|was| now.foco.iter().any(|now| now.obj == was.obj))
    }

    pub(crate) fn has_an_address(&self) -> bool {
        self.pagina.is_some()
    }

    /// Whether a box of the page of `self` has the keyboard there, or nothing of it that tells.
    pub(crate) fn is_under_a_box(&self, now: &Self) -> bool {
        (&self.frame, &self.pagina) == (&now.frame, &now.pagina) && !now.tem_campo() && now.caixas.iter().any(|one| one.is_box)
    }

    /// Whether one field has the keyboard in both, and it is the same one.
    pub(crate) fn same_field(&self, now: &Self) -> bool {
        self.pagina == now.pagina && self.campo().zip(now.campo()).is_some_and(|(was, now)| was.0 == now.0)
    }

    /// The same field, whatever the page is called by now.
    pub(crate) fn same_place(&self, now: &Self) -> bool {
        self.campo().zip(now.campo()).is_some_and(|(was, now)| was.0 == now.0)
    }

    /// The same, but with no menu that `was` had not: nobody saw it yet.
    pub(crate) fn without_new_menus(mut self, was: &Self) -> Self {
        self.caixas.retain(|one| one.is_box || was.caixas.iter().any(|was| was.is(one)));
        self
    }

    /// Whether both are of one moment, as far as an act cares.
    pub(crate) fn same(&self, now: &Self) -> bool {
        let same_boxes = self.caixas.len() == now.caixas.len() && self.caixas.iter().zip(&now.caixas).all(|(was, now)| was.is(now));
        self.pagina == now.pagina && same_boxes && self.same_keyboard(now)
    }

    /// The same, whatever lists and menus are open.
    pub(crate) fn same_but_lists(&self, now: &Self) -> bool {
        let boxes = |olhar: &Self| Self { caixas: olhar.caixas.iter().filter(|one| one.is_box).cloned().collect(), ..olhar.clone() };
        boxes(self).same(&boxes(now))
    }

    /// Whether the page is another one, and not only the same with something else in it, as while one searches.
    pub(crate) fn is_of_another_path(&self, now: &Self) -> bool {
        let path = |olhar: &Self| olhar.pagina.as_deref().and_then(|page| page.split(['?', '#']).next()).map(String::from);
        path(self) != path(now)
    }

    /// Whether the one field that has the keyboard says that it is there to search: what is written there stays, and may change the address.
    pub(crate) fn searches(&self) -> bool {
        self.campo().is_some_and(|(_, name)| {
            let field = crate::risk::Target { opens: false, link: crate::risk::Link::Unknown, name: &name, role: "entry", editable: true, one_line: true, in_page: true };
            crate::risk::is_search(&field)
        })
    }

    /// Whether a box is there that was not. A menu is none.
    pub(crate) fn has_a_new_box(&self, now: &Self) -> bool {
        now.caixas.iter().any(|one| one.is_box && !self.caixas.iter().any(|was| was.is(one)))
    }

    /// Whether the same page is there, without a box that was not. A menu of the app is no matter for a scene, which opens some.
    /// `takes`: what goes out goes to the field with the keyboard, also with a list of suggestions below it.
    pub(crate) fn compara(&self, now: &Self, is_scene: bool, takes: Toma, beside: bool) -> Result<(), crate::trava::Mudou> {
        use crate::trava::Mudou;
        // A page may never tell its address. What is for the keyboard, where nothing says that it has it, is asked about: the window and its
        // title are the same then.
        let both_are_silent = || !is_scene && takes != Toma::Clique && [self, now].iter().all(|olhar| olhar.pagina.is_none() && olhar.foco.is_empty());
        if self.is_browser && (self.pagina != now.pagina || now.pagina.is_none() && !beside && !both_are_silent()) {
            return Err(Mudou::Pagina);
        }
        let is_for_the_field = |list: &Caixa| {
            now.tem_campo()
                && match takes {
                    Toma::Letras => true,
                    Toma::Enter => list.marks == Some(false),
                    Toma::Nada | Toma::Clique => false,
                }
        };
        if now.caixas.iter().any(|one| (one.is_box || !is_scene && !is_for_the_field(one)) && !self.caixas.iter().any(|was| was.is(one))) { Err(Mudou::Caixa) } else { Ok(()) }
    }
}

/// A number that a text tells of itself.
async fn number(conn: &zbus::Connection, obj: &ObjRef, name: &str) -> Option<i32> {
    let value: OwnedValue = call(conn, obj, "org.freedesktop.DBus.Properties", "Get", &(TEXT, name)).await?.body().deserialize().ok()?;
    i32::try_from(value).ok()
}

/// Whether an entry of the list `obj` is marked, so that Enter would take that one. `None` unless the app tells it of its entries.
async fn marks(conn: &zbus::Connection, obj: &ObjRef) -> Option<bool> {
    const ANY: [i32; 5] = [-1; 5];
    let showing = 1 << STATE_SHOWING;
    let (can_be, is) = tokio::join!(matches_all(conn, obj, ANY, showing | 1 << STATE_SELECTABLE), matches_all(conn, obj, ANY, 1 << STATE_SELECTED));
    (!can_be?.is_empty()).then_some(!is?.is_empty())
}

/// All that [`Olhar`] is, asked of `frame` at once. `None` when any of it is not told.
async fn olhar_de(conn: &zbus::Connection, frame: &ObjRef, is_browser: bool) -> Option<Olhar> {
    const ANY: [i32; 5] = [-1; 5];
    // A search stops at the border of a page.
    let mut places = matches(conn, frame, DOCUMENT_ROLES.iter().copied(), STATE_SHOWING).await?;
    let pagina = async { if is_browser { address(conn, &outer_page(conn, frame).await?).await } else { None } };
    places.push(frame.clone());
    let foco = join_all(places.iter().map(|place| matches_all(conn, place, ANY, 1 << STATE_FOCUSED)));
    let caixas = join_all(places.iter().map(|place| matches(conn, place, POPUP_ROLES.iter().copied(), STATE_SHOWING)));
    let (pagina, foco, caixas) = tokio::join!(pagina, foco, caixas);
    let once = |found: Vec<Option<Vec<ObjRef>>>| {
        let mut seen = HashSet::new();
        Some(found.into_iter().collect::<Option<Vec<_>>>()?.into_iter().flatten().filter(|obj| obj != frame && seen.insert(obj.clone())).collect::<Vec<_>>())
    };
    // The window itself is the last place, and what is found there is in no page.
    let of_pages: HashSet<ObjRef> = foco.iter().take(places.len() - 1).flatten().flatten().cloned().collect();
    let of_pages = &of_pages;
    let looks = once(foco)?.into_iter().map(|obj| async move {
        let in_page = of_pages.contains(&obj);
        let (role, name, area, states) = tokio::join!(read_role(conn, &obj), property(conn, &obj, "Name"), extents(conn, &obj), read_states(conn, &obj));
        let (x, y, w, h) = area.unwrap_or_default();
        let rect = Rect { x: x.into(), y: y.into(), w: w.into(), h: h.into() };
        let (role, states) = (role?, states?);
        Some(Foco { obj, role, name: name.unwrap_or_default(), rect, is_field: states >> STATE_EDITABLE & 1 == 1, has_lines: states >> STATE_MULTI_LINE & 1 == 1, states, in_page })
    });
    let foco = join_all(looks).await.into_iter().collect::<Option<Vec<_>>>()?;
    // The page itself is said to have the keyboard along with its field.
    let foco = foco.into_iter().filter(|has| !DOCUMENT_ROLES.contains(&has.role)).collect();
    let boxes = once(caixas)?.into_iter().map(|obj| async move {
        let (role, name) = tokio::join!(read_role(conn, &obj), property(conn, &obj, "Name"));
        let is_box = role.is_none_or(|role| [2, 16].contains(&role));
        // One that tells which of its entries can be chosen tells of the one that is.
        let marks = if is_box { None } else { marks(conn, &obj).await };
        Caixa { obj, name: name.unwrap_or_default(), is_box, marks }
    });
    Some(Olhar { frame: frame.clone(), pagina, is_browser, foco, caixas: join_all(boxes).await, places })
}

/// The fields of a window that may be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Campos {
    pub(crate) all: Vec<ObjRef>,
    /// Whether there are no others.
    pub(crate) is_all: bool,
}

/// The fields of the pages of `frame`, those out of sight as well, and without a page those of the window. None of a password, a code or a card.
async fn fields_in(conn: &zbus::Connection, frame: &ObjRef, is_browser: bool) -> Option<Campos> {
    const ANY: [i32; 5] = [-1; 5];
    const LEVELS: usize = 4;
    const MOST_PAGES: usize = 32;
    let pages_in = |place: ObjRef| async move { matches(conn, &place, DOCUMENT_ROLES.iter().copied(), STATE_SHOWING).await };
    // A search stops at the border of a page, so what is framed in one is looked for there.
    let (mut pages, mut level, mut is_all) = (Vec::<ObjRef>::new(), pages_in(frame.clone()).await?, true);
    for depth in 0.. {
        level.retain(|page| !pages.contains(page));
        if level.is_empty() {
            break;
        }
        if depth == LEVELS || pages.len() + level.len() > MOST_PAGES {
            is_all = false;
            break;
        }
        let below = join_all(level.iter().cloned().map(pages_in)).await;
        pages.append(&mut level);
        is_all &= below.iter().all(Option::is_some);
        level.extend(below.into_iter().flatten().flatten());
    }
    if pages.is_empty() {
        if is_browser {
            return None;
        }
        pages.push(frame.clone());
    }
    let looks = pages.iter().map(|page| async move {
        // One that is written in as a whole is one field.
        if read_states(conn, page).await? >> STATE_EDITABLE & 1 == 1 { Some(vec![page.clone()]) } else { matches_all(conn, page, ANY, 1 << STATE_EDITABLE).await }
    });
    let mut known = HashSet::new();
    let mut listed = Vec::new();
    for found in join_all(looks).await {
        is_all &= found.as_ref().is_some_and(|found| found.len() < MAX_MATCHES as usize);
        listed.extend(found.into_iter().flatten().filter(|obj| known.insert(obj.clone())));
    }
    let looks = listed.into_iter().map(|obj| async move {
        let (role, name, above) = tokio::join!(read_role(conn, &obj), property(conn, &obj, "Name"), parent(conn, &obj));
        (obj, role, name.unwrap_or_default(), above)
    });
    let mut all = Vec::new();
    for (obj, role, name, above) in join_all(looks).await {
        match role {
            // The paragraphs of an editor are read with it.
            _ if above.is_some_and(|above| known.contains(&above)) => {}
            None => is_all = false,
            Some(ROLE_PASSWORD) => {}
            Some(_) if crate::risk::is_secret("entry", &name) => {}
            Some(_) => all.push(obj),
        }
    }
    Some(Campos { all, is_all })
}

/// Whether what had the keyboard still has it, and nothing came up since `was`: as little as tells that, and all of it at once. `None` when any of
/// it is not told.
async fn is_as_it_was(conn: &zbus::Connection, was: &Olhar) -> Option<bool> {
    // A window that is a box itself, as the one that saves, is found in its own search.
    let keeps = join_all(was.foco.iter().map(|has| async { Some(read_states(conn, &has.obj).await? >> STATE_FOCUSED & 1 == 1) }));
    let boxes = join_all(was.places.iter().map(|place| matches(conn, place, POPUP_ROLES.iter().copied(), STATE_SHOWING)));
    let (keeps, boxes) = tokio::join!(keeps, boxes);
    let (keeps, boxes) = (keeps.into_iter().collect::<Option<Vec<_>>>()?, boxes.into_iter().collect::<Option<Vec<_>>>()?);
    Some(keeps.into_iter().all(|keeps| keeps) && boxes.into_iter().flatten().filter(|obj| *obj != was.frame).all(|obj| was.caixas.iter().any(|one| one.obj == obj)))
}

/// The page that `frame` shows, and not what is framed in it. `None` when that is not told in [`PAGES_IN`], and also for two side by side.
/// Its fields are only asked for when somebody `writes`.
async fn page_of(conn: &zbus::Connection, frame: &ObjRef, writes: bool) -> Option<PageNow> {
    let look = async {
        let page = outer_page(conn, frame).await?;
        let there = address(conn, &page).await?;
        let field = if writes { field_of(conn, &page).await.unwrap_or(Field::Untold) } else { Field::Untold };
        // Another page may have come meanwhile, and the field is of that one.
        let is_there = !writes || address(conn, &page).await? == there;
        is_there.then_some(PageNow { address: there, field })
    };
    tokio::time::timeout(PAGES_IN, look).await.ok()?
}

/// How far up from a thing its page is looked for.
const MOST_UP: usize = 100;

/// Of the pages that `frame` shows the one that is in no other.
async fn outer_page(conn: &zbus::Connection, frame: &ObjRef) -> Option<ObjRef> {
    const MOST: usize = 32;
    let mut pages = matches(conn, frame, DOCUMENT_ROLES.iter().copied(), STATE_SHOWING).await?;
    if pages.len() > MOST {
        return None;
    }
    if pages.len() > 1 {
        // It may be in a window of its own, and then nothing above it is known here.
        let of_the_bar = join_all(pages.iter().map(|page| async move {
            let (name, address) = tokio::join!(property(conn, page, "Name"), address(conn, page));
            is_of_the_bar(&name.unwrap_or_default(), address.as_deref())
        }))
        .await;
        let mut own = of_the_bar.into_iter();
        pages.retain(|_| !own.next().unwrap_or(false));
    }
    if let [page] = &pages[..] {
        return Some(page.clone());
    }
    let is_framed = |page: &ObjRef| {
        let (mut at, pages) = (page.clone(), &pages);
        async move {
            for _ in 0..MOST_UP {
                at = parent(conn, &at).await?;
                if at == *frame || pages.contains(&at) {
                    return Some(at != *frame);
                }
            }
            None
        }
    };
    let framed = join_all(pages.iter().map(is_framed)).await.into_iter().collect::<Option<Vec<_>>>()?;
    let outer: Vec<&ObjRef> = pages.iter().zip(framed).filter(|(_, framed)| !framed).map(|(page, _)| page).collect();
    if let [page] = outer[..] { Some(page.clone()) } else { None }
}

/// What Chromium shows below its address bar is a page too, and it is no page of a site: one that takes its name has an address.
fn is_of_the_bar(name: &str, address: Option<&str>) -> bool {
    name == "Omnibox Popup" && address.is_none_or(|address| address.starts_with("chrome://omnibox-popup"))
}

/// The field with the keyboard is the one of `page` when that is the first page above it.
async fn field_of(conn: &zbus::Connection, page: &ObjRef) -> Option<Field> {
    let mut found = matches_all(conn, page, [-1; 5], 1 << STATE_EDITABLE | 1 << STATE_FOCUSED).await?.into_iter();
    let Some(mut at) = found.next() else { return Some(Field::Nowhere) };
    if found.next().is_some() {
        return None;
    }
    for _ in 0..MOST_UP {
        if at == *page {
            return Some(Field::Here);
        }
        let (role, above) = tokio::join!(read_role(conn, &at), parent(conn, &at));
        if DOCUMENT_ROLES.contains(&role?) {
            return Some(Field::Framed);
        }
        at = above?;
    }
    None
}

/// The toplevels of an app, with their titles.
async fn frames_of(conn: &zbus::Connection, app: &ObjRef) -> Vec<(ObjRef, String)> {
    let named = |f: ObjRef| async move {
        let name = property(conn, &f, "Name").await.unwrap_or_default();
        (f, name.trim().to_string())
    };
    stream::iter(children(conn, app).await).map(named).buffered(8).collect().await
}

/// Finds the toplevel of `win`, the window in front, by its title. Only when another window or toplevel has the
/// same one is anything else asked.
async fn find_frame(conn: &zbus::Connection, win: &WmWindow, wm: &WmState) -> Result<Option<ObjRef>, String> {
    let root = ObjRef { bus: REGISTRY.into(), path: ROOT.into() };
    let apps = children(conn, &root).await;
    if apps.is_empty() {
        return Err(NO_APP.into());
    }
    let wanted = win.title.trim().to_string();
    let frames: Vec<(ObjRef, String)> = stream::iter(apps)
        .map(|app| async move { frames_of(conn, &app).await })
        .buffer_unordered(16)
        .flat_map(stream::iter)
        .collect()
        .await;
    let exact: Vec<&(ObjRef, String)> = frames.iter().filter(|(_, n)| !n.is_empty() && *n == wanted).collect();
    let alone = !wm.windows.iter().any(|w| w.id != win.id && w.title.trim() == wanted);
    if exact.len() == 1 && alone {
        return Ok(Some(exact[0].0.clone()));
    }
    if wanted.is_empty() {
        return Ok(None);
    }
    // Titles update a beat apart on each side (`Loading…`), so without the same one a part of it counts.
    let close = |title: &str| title.len() > 3 && (wanted.contains(title) || title.contains(&wanted));
    let whole = !exact.is_empty();
    let asked = if whole { exact } else { frames.iter().filter(|(_, n)| close(n)).collect() };
    let looks = asked.iter().map(|(f, name)| async move {
        let (pid, outer, states) = tokio::join!(process_of(conn, &f.bus), extents(conn, f), read_states(conn, f));
        let fits = outer.and_then(|outer| WindowMapping::derive(win, outer)).is_some();
        Twin { name: name.clone(), pid, fits, active: states.is_some_and(|states| states >> STATE_ACTIVE & 1 == 1) }
    });
    let found = join_all(looks).await;
    let same = |title: &str| title == wanted || !whole && (close(title) || found.iter().any(|twin| twin.name == title));
    Ok(the_one_in_front(&found, win, wm, same).map(|i| asked[i].0.clone()))
}

type MatchRule<'a> = (
    Vec<i32>,
    i32,
    std::collections::HashMap<&'a str, &'a str>,
    i32,
    Vec<i32>,
    i32,
    Vec<&'a str>,
    i32,
    bool,
);

/// Server-side search (`Collection.GetMatches`): one round trip instead of thousands of nodes.
/// `None` means the toolkit does not support it.
async fn matches(
    conn: &zbus::Connection,
    root: &ObjRef,
    roles: impl Iterator<Item = u32>,
    state: u32,
) -> Option<Vec<ObjRef>> {
    let mut role_bits = [0i32; 5];
    for role in roles {
        role_bits[(role / 32) as usize] |= (1u32 << (role % 32)) as i32;
    }
    matches_all(conn, root, role_bits, 1 << state).await
}

/// The same for one of the roles of these bits, with all of the states of `states`.
async fn matches_all(conn: &zbus::Connection, root: &ObjRef, role_bits: [i32; 5], states: u32) -> Option<Vec<ObjRef>> {
    const MATCH_ALL: i32 = 1;
    const MATCH_ANY: i32 = 2;
    const SORT_CANONICAL: u32 = 1;
    let rule: MatchRule = (
        vec![states as i32, 0],
        MATCH_ALL,
        std::collections::HashMap::new(),
        MATCH_ALL,
        role_bits.to_vec(),
        MATCH_ANY,
        Vec::new(),
        MATCH_ALL,
        false,
    );
    let body = (rule, SORT_CANONICAL, MAX_MATCHES, true);
    let reply = call(conn, root, COLLECTION, "GetMatches", &body).await?;
    reply.body().deserialize::<Vec<(String, OwnedObjectPath)>>().ok().map(to_refs)
}

/// How many elements answer for themselves when the hit test is asked in this unit.
async fn count_hits(
    conn: &zbus::Connection,
    frame: &ObjRef,
    sample: &[Element],
    mapping: WindowMapping,
    unit: f64,
) -> usize {
    let asked = sample.iter().cloned().map(|element| async move {
        let (x, y) = mapping.to_surface(element.rect.center(), unit);
        matches!(hit_test(conn, frame, &element, x, y).await, HitTest::Same)
    });
    join_all(asked).await.into_iter().filter(|hit| *hit).count()
}

/// Scale of the monitor that shows a window.
fn output_scale(wm: &WmState, win: &WmWindow) -> f64 {
    let scale = wm.outputs.iter().find(|o| o.name == win.output).map_or(1.0, |o| o.scale);
    if scale.is_finite() && scale > 0.0 { scale } else { 1.0 }
}

/// Scheme and host of a web address: what a page and the links that stay on its site share.
fn site_of(address: &str) -> Option<&str> {
    let start = ["http://", "https://"].iter().find(|s| address.get(..s.len()).is_some_and(|a| a.eq_ignore_ascii_case(s)))?.len();
    let end = address[start..].find(['/', '?', '#']).map_or(address.len(), |at| start + at);
    (end > start).then_some(&address[..end])
}

/// Address of a document. Chromium knows it only as "URI" and Firefox only as "DocURL"; both answer
/// the other name with an empty text.
async fn address(conn: &zbus::Connection, page: &ObjRef) -> Option<String> {
    for name in ["URI", "DocURL"] {
        let reply = call(conn, page, DOCUMENT, "GetAttributeValue", &(name,)).await?;
        if let Some(address) = reply.body().deserialize::<String>().ok().filter(|a| !a.is_empty()) {
            return Some(address);
        }
    }
    None
}

/// Whether the way up from an object ends in its window, with no page in between. What a page says of
/// its parts does not change that; what does not answer is no proof.
async fn is_outside(conn: &zbus::Connection, obj: &ObjRef) -> bool {
    const LEVELS: usize = 64;
    let mut at = obj.clone();
    for _ in 0..LEVELS {
        let Some(up) = parent(conn, &at).await else { return false };
        match read_role(conn, &up).await {
            Some(ROLE_FRAME | ROLE_APPLICATION) => return true,
            Some(role) if !DOCUMENT_ROLES.contains(&role) => at = up,
            _ => return false,
        }
    }
    false
}

/// Whether an object is where a terminal takes its keys. xterm.js, which nearly every page with a
/// terminal is made of, draws the screen and reads the keys from a box that nobody sees.
async fn terminal_at(conn: &zbus::Connection, obj: &ObjRef) -> Terminal {
    // The box stands two levels below the terminal; browsers leave some out.
    const LEVELS: usize = 4;
    let is_marked = |of: &HashMap<String, String>| {
        let marks = ["class", "id"].iter().filter_map(|key| of.get(*key)).flat_map(|value| value.split_whitespace());
        marks.into_iter().any(|mark| mark == "terminal" || mark.starts_with("xterm") || mark.starts_with("hterm"))
    };
    let (role, name, area, about) =
        tokio::join!(read_role(conn, obj), property(conn, obj, "Name"), extents(conn, obj), attributes(conn, obj));
    // "Terminal input", "Terminal 1, bash". An airport has terminals too.
    let called = name.is_some_and(|name| {
        let name = name.trim().to_lowercase();
        name.strip_prefix("terminal").is_some_and(|rest| rest.is_empty() || rest.starts_with(" input") || rest.contains(", "))
    });
    if role == Some(ROLE_TERMINAL) || about.as_ref().is_some_and(is_marked) || called {
        return Terminal::Yes;
    }
    let mut at = obj.clone();
    // Whether everything around it answered, up to the page or as far as one looks.
    let mut told = true;
    for _ in 0..LEVELS {
        let Some(up) = parent(conn, &at).await else {
            told = false;
            break;
        };
        let (role, about) = tokio::join!(read_role(conn, &up), attributes(conn, &up));
        if role == Some(ROLE_TERMINAL) || about.as_ref().is_some_and(is_marked) {
            return Terminal::Yes;
        }
        if role.is_some_and(|role| role == ROLE_FRAME || DOCUMENT_ROLES.contains(&role)) {
            break;
        }
        told &= role.is_some() && about.is_some();
        at = up;
    }
    let Some(about) = about else { return Terminal::Untold };
    match only_catches_keys(about.get("tag").map(String::as_str), is_small(area.map(|(_, _, w, _)| w))) {
        Some(true) => Terminal::Yes,
        Some(false) if told => Terminal::No,
        _ => Terminal::Untold,
    }
}

/// Whether nobody could read what they type in a box that is so wide. An app that gives no width, or none that a box can have, did not tell.
fn is_small(width: Option<i32>) -> Option<bool> {
    const UNSEEN: i32 = 30;
    width.filter(|width| *width > 0).map(|width| width < UNSEEN)
}

/// Whether a box is one for many lines where nobody can see one, which only catches keys. `None`: it does not tell how big it is. A browser may keep the
/// `tag` to itself, and small boxes catch the keys of many other things too, as of a remote screen: see [`SceneClient::takes_lines`].
fn only_catches_keys(tag: Option<&str>, is_small: Option<bool>) -> Option<bool> {
    if tag.is_some_and(|tag| tag.eq_ignore_ascii_case("textarea")) { is_small } else { Some(false) }
}

async fn attributes(conn: &zbus::Connection, obj: &ObjRef) -> Option<HashMap<String, String>> {
    call(conn, obj, ACCESSIBLE, "GetAttributes", &()).await?.body().deserialize().ok()
}

/// Whether something else in `root` has the role and the name of `of`. `None` when that is not told.
async fn has_a_twin(conn: &zbus::Connection, root: &ObjRef, of: &Element, role: u32) -> Option<bool> {
    const MOST: usize = 120;
    let name = crate::risk::plain(&of.name);
    let found = match matches(conn, root, std::iter::once(role), STATE_VISIBLE).await {
        Some(found) => found,
        // It does not search by itself.
        None => {
            let (mut all, mut level, mut read) = (Vec::new(), vec![root.clone()], 0);
            while !level.is_empty() {
                read += level.len();
                if read > MOST {
                    return None;
                }
                level = join_all(level.iter().map(|obj| children(conn, obj))).await.into_iter().flatten().collect();
                let roles = join_all(level.iter().map(|obj| read_role(conn, obj))).await;
                all.extend(level.iter().zip(roles).filter(|(_, is)| *is == Some(role)).map(|(obj, _)| obj.clone()));
            }
            all
        }
    };
    if found.len() > MOST {
        return None;
    }
    let names = join_all(found.iter().filter(|obj| **obj != of.obj).map(|obj| property(conn, obj, "Name"))).await;
    Some(names.into_iter().flatten().any(|is| crate::risk::plain(&is) == name))
}

/// What is said beside `element` in its line: what the first box about it says that says anything but it.
async fn line_of(conn: &zbus::Connection, of: &Element) -> Option<String> {
    const LEVELS: usize = 6;
    let element = &of.obj;
    let own = read_role(conn, element).await?;
    let mut below = element.clone();
    for _ in 0..LEVELS {
        let up = parent(conn, &below).await?;
        let role = read_role(conn, &up).await?;
        if role == ROLE_FRAME || DOCUMENT_ROLES.contains(&role) {
            return None;
        }
        // What has another one of that name in it is the list, and no line of it.
        if has_a_twin(conn, &up, of, own).await? {
            return None;
        }
        // A tab holds its page. What is said in there changes by itself, and is no line of a button beside it.
        let (texts, _) = texts_of(conn, children(conn, &up).await, element, of.page.is_some()).await;
        if !texts.is_empty() {
            // The sign for what is no text, and what is said twice, as by a box and by the text in it.
            let mut line: Vec<String> = Vec::new();
            for text in texts.iter().map(|text| text.replace('\u{fffc}', " ").split_whitespace().collect::<Vec<_>>().join(" ")).filter(|text| !text.is_empty()) {
                if !line.contains(&text) {
                    line.push(text);
                }
            }
            return Some(line.join(" "));
        }
        below = up;
    }
    None
}

/// What `obj` says with all that is in it, by the parts that have no others. `None` as well where it says more than they do: some programs have
/// the words in the whole, and only what is no word in the parts.
fn text_of<'a>(conn: &'a zbus::Connection, obj: ObjRef, left: &'a std::sync::atomic::AtomicUsize, deep: usize) -> std::pin::Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
    use std::sync::atomic::Ordering::Relaxed;
    Box::pin(async move {
        if deep == 0 || left.fetch_update(Relaxed, Relaxed, |left| left.checked_sub(1)).is_err() {
            return None;
        }
        let (own, kids) = tokio::join!(call(conn, &obj, TEXT, "GetText", &(0i32, -1i32)), call(conn, &obj, ACCESSIBLE, "GetChildren", &()));
        let own = own.and_then(|own| own.body().deserialize::<String>().ok());
        let kids = to_refs(kids?.body().deserialize::<Vec<(String, OwnedObjectPath)>>().ok()?);
        if kids.is_empty() {
            return match own {
                Some(own) => Some(own),
                None => PICTURE_ROLES.contains(&read_role(conn, &obj).await?).then(|| PICTURE.into()),
            };
        }
        let is_one = kids.len() == 1;
        let part = |kid: ObjRef| async move {
            let role = async { if is_one { None } else { read_role(conn, &kid).await } };
            let (says, role) = tokio::join!(text_of(conn, kid.clone(), left, deep - 1), role);
            Some((says?, role.is_some_and(|role| LINE_ROLES.contains(&role))))
        };
        let parts = in_lines(join_all(kids.into_iter().map(part)).await.into_iter().collect::<Option<Vec<_>>>()?);
        let letters = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).count();
        own.is_none_or(|own| letters(&own) <= letters(&parts)).then_some(parts)
    })
}

async fn text_around(conn: &zbus::Connection, element: &ObjRef) -> Option<Surroundings> {
    // Neighbours of an element inside a page that has no boxes, before and after it.
    const BEFORE: usize = 6;
    const AFTER: usize = 3;
    const LEVELS: usize = 4;
    let mut level: Vec<ObjRef> = Vec::new();
    let mut below = element.clone();
    let mut boxes = 0;
    let (mut dialog, mut alert) = (false, false);
    let (mut form, mut menu, mut tools) = (false, false, false);
    for _ in 0..12 {
        let up = parent(conn, &below).await?;
        let role = read_role(conn, &up).await?;
        let kids = children(conn, &up).await;
        form |= role == ROLE_FORM;
        tools |= role == ROLE_TOOL_BAR;
        menu |= MENUS_AROUND.contains(&role);
        if BOXES_AROUND.contains(&role) {
            level = kids;
            dialog = true;
            alert = role == ROLE_ALERT;
            break;
        }
        if boxes < LEVELS {
            let at = kids.iter().position(|kid| *kid == below).unwrap_or(0);
            level.extend(kids.into_iter().skip(at.saturating_sub(BEFORE)).take(BEFORE + AFTER + 1).filter(|kid| *kid != below));
        }
        boxes += 1;
        if role == ROLE_FRAME || DOCUMENT_ROLES.contains(&role) {
            break;
        }
        below = up;
    }
    let mut inside = if holds_input(conn, element).await { Vec::new() } else { texts_below(conn, children(conn, element).await, element).await.0 };
    inside.extend(property(conn, element, "Description").await.filter(|text| !text.trim().is_empty()));
    let (near, heads) = texts_below(conn, level, element).await;
    Some(Surroundings { alert, dialog, form, menu, tools, near, heads, inside })
}

/// Whether what an object holds is the user's: a field of any kind. One that does not say counts too.
async fn holds_input(conn: &zbus::Connection, obj: &ObjRef) -> bool {
    holds_input_as(conn, obj).await.0
}

/// The same, and its role.
async fn holds_input_as(conn: &zbus::Connection, obj: &ObjRef) -> (bool, Option<u32>) {
    let (role, states) = tokio::join!(read_role(conn, obj), read_states(conn, obj));
    let field = |role: u32| role == ROLE_PASSWORD || matches!(role_label(role), Some("entry" | "spin" | "password"));
    (role.is_none_or(field) || states.is_none_or(|states| states >> STATE_EDITABLE & 1 == 1), role)
}

/// Names and texts of `level` and of what is below, without `but`, and those of headings again. Of a field only
/// the name.
async fn texts_below(conn: &zbus::Connection, level: Vec<ObjRef>, but: &ObjRef) -> (Vec<String>, Vec<String>) {
    texts_of(conn, level, but, true).await
}

/// The same, and those of a page only `in_pages`.
async fn texts_of(conn: &zbus::Connection, mut level: Vec<ObjRef>, but: &ObjRef, in_pages: bool) -> (Vec<String>, Vec<String>) {
    let (mut out, mut heads) = (Vec::new(), Vec::new());
    let mut read = 0;
    let mut seen = HashSet::from([but.clone()]);
    while !level.is_empty() && read < MOST_AROUND {
        level.retain(|obj| seen.insert(obj.clone()));
        level.truncate(MOST_AROUND - read);
        read += level.len();
        let found: Vec<_> = stream::iter(level)
            .map(|obj| async move {
                let (input, role) = holds_input_as(conn, &obj).await;
                if !in_pages && role.is_some_and(|role| DOCUMENT_ROLES.contains(&role)) {
                    return (None, None, Vec::new(), false);
                }
                if input {
                    return (property(conn, &obj, "Name").await, None, Vec::new(), false);
                }
                let (name, text, kids) =
                    tokio::join!(property(conn, &obj, "Name"), call(conn, &obj, TEXT, "GetText", &(0i32, -1i32)), children(conn, &obj));
                let text = text.and_then(|reply| reply.body().deserialize::<String>().ok());
                (name, text, kids, role == Some(ROLE_HEADING))
            })
            .buffered(PARALLEL_CALLS)
            .collect()
            .await;
        level = Vec::new();
        for (name, text, kids, heads_it) in found {
            let said = [name, text].into_iter().flatten().filter(|t| !t.trim().is_empty());
            out.extend(said.inspect(|said| if heads_it { heads.push(said.clone()) }));
            level.extend(kids);
        }
    }
    (out, heads)
}

/// Name of the toolkit behind a window: `Chromium` (Electron too), `Gecko`, `GTK`...
async fn toolkit(conn: &zbus::Connection, frame: &ObjRef) -> Option<String> {
    let app = parent(conn, frame).await?;
    let body = ("org.a11y.atspi.Application", "ToolkitName");
    let reply = call(conn, &app, "org.freedesktop.DBus.Properties", "Get", &body).await?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    String::try_from(value).ok()
}

/// How many of the app's pixels make a logical one inside a page.
///
/// On a scaled monitor Chromium reports its own toolbar in logical pixels and the page in device
/// pixels. `scale` is the candidate (1 for other toolkits). A page that fills the window exactly
/// in logical pixels comes from a Chromium without that quirk.
fn page_unit(page: (i32, i32, i32, i32), frame: (i32, i32, i32, i32), scale: f64) -> f64 {
    const SLACK: i32 = 24; // both shadows of a Chrome window, and rounding
    let right = page.0 + page.2 - frame.2;
    let bottom = page.1 + page.3 - frame.3;
    let fills_window = right.abs() <= SLACK && bottom.abs() <= SLACK;
    if fills_window { 1.0 } else { scale }
}

/// An object and, when it is inside a page, the unit of its positions.
type Found = (ObjRef, Option<f64>);
/// What is in the menus of a window. `None` when the app did not say.
type InMenus = Option<HashSet<ObjRef>>;

/// Everything in a menu that is open over the window. The name of a menu in a fixed bar is not: it is in the bar.
async fn in_open_menus(conn: &zbus::Connection, frame: &ObjRef) -> InMenus {
    let menus = matches(conn, frame, MENU_ROLES.iter().copied(), STATE_SHOWING).await?;
    let inside = join_all(menus.iter().map(|menu| matches(conn, menu, interactive_roles(), STATE_SHOWING))).await;
    let mut all = HashSet::new();
    for (menu, inside) in menus.iter().zip(inside) {
        all.extend(inside?.into_iter().filter(|obj| obj != menu));
    }
    Some(all)
}

/// Finds interactive objects in the window chrome and in every web document on screen.
async fn find_interactive(
    conn: &zbus::Connection,
    frame: &ObjRef,
    outer: (i32, i32, i32, i32),
    page_scale: f64,
) -> Result<(Vec<Found>, Vec<ObjRef>, InMenus), String> {
    // Inside a page `VISIBLE` also brings what is below the fold (Dive can scroll to it); in the
    // window chrome only `SHOWING` is right, or menus and tabs that are closed would be listed.
    let (chrome, menus) =
        tokio::join!(matches(conn, frame, interactive_roles(), STATE_SHOWING), in_open_menus(conn, frame));
    let Some(chrome) = chrome else {
        let (found, menus) = walk(conn, frame, outer, page_scale).await;
        return Ok((found, Vec::new(), Some(menus)));
    };
    let chrome = chrome.into_iter().map(|obj| (obj, None));
    let mut inside: Vec<Found> = Vec::new();
    // Searches stop at document borders, so each page and iframe is asked separately.
    let mut pending: Vec<Found> = vec![(frame.clone(), None)];
    let mut seen = HashSet::from([frame.clone()]);
    for _ in 0..4 {
        let found = join_all(
            pending.drain(..).map(|parent| pages_in(conn, parent, outer, page_scale)),
        )
        .await;
        let pages: Vec<Found> = found
            .into_iter()
            .flatten()
            .filter(|(page, _)| seen.insert(page.clone()))
            .take(24)
            .collect();
        if pages.is_empty() {
            break;
        }
        let found = join_all(pages.iter().cloned().map(|page| controls_in(conn, page))).await;
        inside.extend(found.into_iter().flatten());
        pending = pages;
    }
    // Pages first: when a search crosses the border, the unit of the page is the right one.
    let mut unique = HashSet::new();
    let out: Vec<Found> =
        inside.into_iter().chain(chrome).filter(|(obj, _)| unique.insert(obj.clone())).collect();
    seen.remove(frame);
    let pages: Vec<ObjRef> = seen.into_iter().collect();
    if out.is_empty() {
        let (found, menus) = walk(conn, frame, outer, page_scale).await;
        return Ok((found, pages, Some(menus)));
    }
    Ok((out, pages, menus))
}

fn is_stop_button(e: &Element) -> bool {
    e.page.is_none()
        && e.role == "button"
        && e.name.split_whitespace().next().is_some_and(|w| STOP_WORDS.contains(&w.to_lowercase().as_str()))
}

fn interactive_roles() -> impl Iterator<Item = u32> {
    INTERACTIVE_ROLES.iter().map(|(role, _)| *role)
}

/// Documents right below `parent`. An iframe uses the unit of the page it is in.
async fn pages_in(
    conn: &zbus::Connection,
    (parent, unit): Found,
    outer: (i32, i32, i32, i32),
    page_scale: f64,
) -> Vec<Found> {
    let pages = matches(conn, &parent, DOCUMENT_ROLES.iter().copied(), STATE_SHOWING).await;
    let mut out = Vec::new();
    for page in pages.unwrap_or_default() {
        let unit = match unit {
            Some(unit) => unit,
            None => unit_of_page(conn, &page, outer, page_scale).await,
        };
        out.push((page, Some(unit)));
    }
    out
}

async fn controls_in(conn: &zbus::Connection, (page, unit): Found) -> Vec<Found> {
    let found = matches(conn, &page, interactive_roles(), STATE_VISIBLE).await;
    found.unwrap_or_default().into_iter().map(|obj| (obj, unit)).collect()
}

async fn unit_of_page(
    conn: &zbus::Connection,
    page: &ObjRef,
    outer: (i32, i32, i32, i32),
    page_scale: f64,
) -> f64 {
    if page_scale == 1.0 {
        return 1.0;
    }
    extents(conn, page).await.map_or(page_scale, |area| page_unit(area, outer, page_scale))
}

/// [`SceneClient::password_in`] for toolkits without `Collection`. One part that does not answer may be the field.
async fn password_below(conn: &zbus::Connection, frame: ObjRef) -> Option<bool> {
    const MOST: usize = 2000;
    let mut level = vec![frame];
    let mut read = 0usize;
    while !level.is_empty() {
        read += level.len();
        if read > MOST {
            return None;
        }
        let look = |obj: ObjRef| async move { tokio::join!(read_role(conn, &obj), call(conn, &obj, ACCESSIBLE, "GetChildren", &())) };
        let answers: Vec<_> = stream::iter(level).map(look).buffered(PARALLEL_CALLS).collect().await;
        level = Vec::new();
        for (role, kids) in answers {
            if role? == ROLE_PASSWORD {
                return Some(true);
            }
            level.extend(to_refs(kids?.body().deserialize::<Vec<(String, OwnedObjectPath)>>().ok()?));
        }
    }
    Some(false)
}

/// Breadth-first fallback for toolkits without `Collection`.
async fn walk(
    conn: &zbus::Connection,
    frame: &ObjRef,
    outer: (i32, i32, i32, i32),
    page_scale: f64,
) -> (Vec<Found>, HashSet<ObjRef>) {
    let mut level: Vec<Found> = vec![(frame.clone(), None)];
    let mut out = Vec::new();
    let mut in_menus = HashSet::new();
    let mut visited = 0usize;
    for _ in 0..40 {
        if level.is_empty() || visited > 4000 || out.len() >= MAX_MATCHES as usize {
            break;
        }
        visited += level.len();
        let batch: Vec<(Found, Option<u32>, Vec<ObjRef>)> = stream::iter(level)
            .map(|object| visit(conn, object, outer, page_scale))
            .buffered(PARALLEL_CALLS)
            .collect()
            .await;
        level = Vec::new();
        for ((obj, unit), role, kids) in batch {
            if role.is_some_and(|r| MENU_ROLES.contains(&r)) || in_menus.contains(&obj) {
                in_menus.extend(kids.iter().cloned());
            }
            if role.is_some_and(|r| role_label(r).is_some()) {
                out.push((obj, unit));
            }
            level.extend(kids.into_iter().map(|kid| (kid, unit)));
        }
    }
    (out, in_menus)
}

async fn visit(
    conn: &zbus::Connection,
    (obj, unit): Found,
    outer: (i32, i32, i32, i32),
    page_scale: f64,
) -> (Found, Option<u32>, Vec<ObjRef>) {
    let (role, kids) = tokio::join!(read_role(conn, &obj), children(conn, &obj));
    let opens_page = role.is_some_and(|r| DOCUMENT_ROLES.contains(&r));
    let unit = match unit {
        None if opens_page => Some(unit_of_page(conn, &obj, outer, page_scale).await),
        known => known,
    };
    ((obj, unit), role, kids)
}

/// What became of the reading of one object.
enum Read {
    There(Box<Element>),
    /// The app has not told yet where it is.
    Asleep,
    /// It is no target, or did not answer.
    No,
}

/// Asks again for what is `asleep` until it is there, and returns how many never were. What sleeps on once others
/// are awake is not waited for, and hardly longer where the page was `up` before anybody asked.
async fn wake<T: Clone, F: Future<Output = Vec<bool>>>(mut asleep: Vec<T>, up: bool, sleeps: impl Fn(Vec<T>) -> F) -> usize {
    /// A page of 500 buttons took 70 ms to be all there.
    const LOOKS_WHEN_UP: u32 = 10;
    let until = Instant::now() + WAKES;
    let (mut awake, mut idle) = (false, 0);
    while !asleep.is_empty() && Instant::now() < until && !(awake && idle == 2 || up && idle == LOOKS_WHEN_UP) {
        tokio::time::sleep(WAKES_EVERY).await;
        let mut still = sleeps(asleep.clone()).await.into_iter();
        let before = asleep.len();
        asleep.retain(|_| still.next() == Some(true));
        idle = if asleep.len() < before { 0 } else { idle + 1 };
        awake |= idle == 0;
    }
    asleep.len()
}

async fn read_all(conn: &zbus::Connection, refs: Vec<Found>, mapping: WindowMapping, menus: Option<&HashSet<ObjRef>>) -> Vec<Read> {
    let read = |(obj, page): Found| {
        // Inside a page a menu is part of it, and its place is from the page.
        let menu = if page.is_some() { Some(false) } else { menus.map(|inside| inside.contains(&obj)) };
        read_element(conn, obj, page, mapping, menu)
    };
    stream::iter(refs).map(read).buffered(PARALLEL_CALLS).collect().await
}

async fn read_element(
    conn: &zbus::Connection,
    obj: ObjRef,
    page: Option<f64>,
    mapping: WindowMapping,
    // `None` when the app did not say what is in its menus.
    menu: Option<bool>,
) -> Read {
    let (role, name, states, area) = tokio::join!(
        read_role(conn, &obj),
        property(conn, &obj, "Name"),
        read_states(conn, &obj),
        extents(conn, &obj),
    );
    if area == Some(ASLEEP) {
        return Read::Asleep;
    }
    let target = async {
        let role = role_label(role?)?;
        let menu = menu.unwrap_or(role == "menuitem");
        let states = states?;
        let area = area.filter(|(x, y, w, h)| *w > 2 && *h > 2 && !(*x < -30_000 || *y < -30_000))?;
        if states >> STATE_DEFUNCT & 1 == 1 {
            return None;
        }
        let editable = matches!(role, "entry" | "password") || states >> STATE_EDITABLE & 1 == 1;
        // Static text is only a target when it can be edited.
        if role == "text" && !editable {
            return None;
        }
        let mut name = name.unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            name = property(conn, &obj, "Description").await.unwrap_or_default();
        }
        if name.is_empty() {
            if !editable {
                return None;
            }
            name = "(campo sem nome)".into();
        }
        let rect = mapping.to_global(area, page.unwrap_or(1.0));
        let (cx, cy) = rect.center();
        Some(Element {
            id: 0,
            role: if role == "text" { "entry" } else { role },
            name: name.chars().take(90).collect(),
            offscreen: states >> STATE_SHOWING & 1 == 0 || !menu && !mapping.content.contains(cx, cy),
            rect,
            states,
            obj,
            page,
            menu,
        })
    };
    target.await.map_or(Read::No, |e| Read::There(Box::new(e)))
}

/// Reading order, no duplicates, visible elements first when the page is huge.
fn arrange(mut found: Vec<Element>, rev: u32) -> Vec<Element> {
    let mut seen = HashSet::new();
    found.retain(|e| {
        seen.insert((e.name.clone(), e.rect.x as i64, e.rect.y as i64, e.rect.w as i64))
    });
    found.sort_by(|a, b| {
        (a.offscreen, (a.rect.y / 12.0) as i64, a.rect.x as i64).cmp(&(
            b.offscreen,
            (b.rect.y / 12.0) as i64,
            b.rect.x as i64,
        ))
    });
    // Ids are spaced by 1000 per revision.
    found.truncate(999);
    // Ids carry the scene revision, so an id from an older list can never hit a new element. Five
    // digits cost a model as many tokens as four, and do not come back while a scene is remembered.
    let base = (rev % 90 + 10) * 1000;
    for (i, e) in found.iter_mut().enumerate() {
        e.id = base + i as u32;
    }
    found
}

/// What is at a point where an element is meant to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Under {
    It,
    Other,
    /// The app did not say.
    Untold,
}

enum HitTest {
    Same,
    Other(String),
    Unknown,
}

async fn parent(conn: &zbus::Connection, obj: &ObjRef) -> Option<ObjRef> {
    let reply =
        call(conn, obj, "org.freedesktop.DBus.Properties", "Get", &(ACCESSIBLE, "Parent")).await?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    to_refs(vec![<(String, OwnedObjectPath)>::try_from(value).ok()?]).pop()
}

/// The first point of `visible` that really belongs to `element`. The centre of the box around a wrapped link can be empty space, so the
/// app is asked about each. `Err`: the name of what is there instead, or `None` when nobody tells.
async fn point_of(conn: &zbus::Connection, frame: &ObjRef, element: &Element, visible: &Rect, mapping: WindowMapping, hit_scale: f64) -> Result<(f64, f64), Option<String>> {
    let dx = (visible.w / 2.0 - 1.0).clamp(0.0, 10.0);
    let dy = (visible.h / 2.0 - 1.0).clamp(0.0, 8.0);
    let mut covered_by = None;
    for point in [visible.center(), (visible.x + dx, visible.y + dy), (visible.x + visible.w - dx, visible.y + visible.h - dy)] {
        let (sx, sy) = mapping.to_surface(point, hit_scale);
        match hit_test(conn, frame, element, sx, sy).await {
            HitTest::Same => return Ok(point),
            HitTest::Other(name) => _ = covered_by.get_or_insert(name),
            HitTest::Unknown => {}
        }
    }
    Err(covered_by)
}

/// Deepest object at a surface point. Containers answer only for their own children, so this
/// descends until the answer stops changing.
async fn object_at(conn: &zbus::Connection, root: &ObjRef, x: i32, y: i32) -> Option<ObjRef> {
    let mut current = root.clone();
    for _ in 0..40 {
        let Some(reply) =
            call(conn, &current, COMPONENT, "GetAccessibleAtPoint", &(x, y, COORD_WINDOW)).await
        else {
            break;
        };
        let Ok(next) = reply.body().deserialize::<(String, OwnedObjectPath)>() else { break };
        let Some(next) = to_refs(vec![next]).pop() else { break };
        if next == current {
            break;
        }
        current = next;
    }
    (current != *root).then_some(current)
}

/// Asks the app which object is at a surface point and whether it belongs to `target`.
async fn hit_test(
    conn: &zbus::Connection,
    frame: &ObjRef,
    element: &Element,
    x: i32,
    y: i32,
) -> HitTest {
    let target = &element.obj;
    let Some(found) = object_at(conn, frame, x, y).await else { return HitTest::Unknown };
    if belongs_to(conn, &found, target).await {
        return HitTest::Same;
    }
    // The frame does not always see the surface the target lives on, so ask that surface itself.
    let mut up = parent(conn, target).await;
    for _ in 0..48 {
        let Some(obj) = up else { break };
        if obj == *frame {
            break;
        }
        let role = read_role(conn, &obj).await.unwrap_or_default();
        // Menus and panels float above the page while the frame answers for what is underneath.
        // An element inside an open popup is on top by definition.
        if POPUP_ROLES.contains(&role) {
            return match object_at(conn, &obj, x, y).await {
                Some(inner) if belongs_to(conn, &inner, target).await => HitTest::Same,
                // It answered, and something else is on top.
                Some(inner) => HitTest::Other(label_of(conn, &inner).await),
                None => HitTest::Unknown,
            };
        }
        if DOCUMENT_ROLES.contains(&role) {
            // Electron answers with the empty view that hosts the page and never looks inside.
            if !hosts(conn, &found, &obj, element.unit()).await {
                break;
            }
            return match object_at(conn, &obj, x, y).await {
                Some(inner) if belongs_to(conn, &inner, target).await => HitTest::Same,
                Some(inner) => HitTest::Other(label_of(conn, &inner).await),
                None => HitTest::Unknown,
            };
        }
        up = parent(conn, &obj).await;
    }
    HitTest::Other(label_of(conn, &found).await)
}

/// Whether `found` is `target` or sits inside it: a label or icon of a button is the button.
async fn belongs_to(conn: &zbus::Connection, found: &ObjRef, target: &ObjRef) -> bool {
    let mut up = Some(found.clone());
    for _ in 0..8 {
        match up {
            Some(obj) if obj == *target => return true,
            Some(obj) => up = parent(conn, &obj).await,
            None => return false,
        }
    }
    false
}

/// Whether `found` is a plain container at least as large as the document, as opposed to
/// something that sits on top of part of it.
async fn hosts(conn: &zbus::Connection, found: &ObjRef, document: &ObjRef, unit: f64) -> bool {
    let (role, outer, inner) =
        tokio::join!(read_role(conn, found), extents(conn, found), extents(conn, document));
    role.is_some_and(|r| CONTAINER_ROLES.contains(&r))
        && outer.zip(inner).is_some_and(|((ox, oy, ow, oh), (x, y, w, h))| {
            let logical = |v: i32| (f64::from(v) / unit).floor() as i32;
            let (right, bottom) = (logical(x + w), logical(y + h));
            ox <= logical(x) + 1 && oy <= logical(y) + 1 && ox + ow + 1 >= right && oy + oh + 1 >= bottom
        })
}

async fn label_of(conn: &zbus::Connection, obj: &ObjRef) -> String {
    let name = property(conn, obj, "Name").await.unwrap_or_default();
    if name.is_empty() { "(unnamed)".into() } else { name }
}

/// Compact description of a scene for the trace.
pub fn scene_event(scene: &Scene, trigger: &str) -> Value {
    json!({
        "trigger": trigger,
        "rev": scene.rev,
        "window": scene.window_id,
        "app": scene.app_id,
        "title": scene.title,
        "build_ms": scene.build_ms,
        "elements": scene.elements.len(),
        "visible": scene.elements.iter().filter(|e| !e.offscreen).count(),
        "mapping": scene.mapping,
        "note": scene.note,
        "loading": scene.loading,
    })
}

/// Where the caret is in a part of a field, and the letters right before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Caret {
    pub(crate) obj: ObjRef,
    pub(crate) caret: i32,
    pub(crate) says: String,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    thread_local! {
        /// How often the apps of the session were to be asked to describe their windows.
        pub(crate) static A11Y_ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// What `describes_itself` says, and how often it was asked.
        pub(crate) static DESCRIBES: std::cell::Cell<Option<Option<bool>>> = const { std::cell::Cell::new(None) };
        pub(crate) static DESCRIBES_ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    thread_local! {
        /// What the text field of a test shows when it is read, `None` for a field that does not answer. While
        /// this is set, the field of the test has the keyboard.
        pub(crate) static FIELD: std::cell::RefCell<Option<Box<dyn FnMut() -> Option<String>>>> = const { std::cell::RefCell::new(None) };
    }

    thread_local! {
        /// The keyboard went to another field than the one of the test.
        pub(crate) static ELSEWHERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    thread_local! {
        /// Whether the field of a test is in a table.
        pub(crate) static TABLE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(Some(false)) };
        /// What the page of a test is about.
        pub(crate) static ABOUT: std::cell::RefCell<Option<About>> = const { std::cell::RefCell::new(None) };
        /// The address that the page of a test answers with, for the question that the user reads. Without it there is no answer.
        pub(crate) static ADDRESS: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
        /// What the window of a test says besides its controls. Nothing, unless this is set.
        pub(crate) static WORDS: std::cell::RefCell<Option<Box<dyn FnMut() -> Vec<Words>>>> = const { std::cell::RefCell::new(None) };
    }

    thread_local! {
        /// What the app of the test says that its window in front is: 16 is a dialog, 23 a common window, and whether it is modal.
        pub(crate) static ROLE: std::cell::Cell<Option<(u32, bool)>> = const { std::cell::Cell::new(None) };
    }

    thread_local! {
        /// What is under the pointer and under the keyboard, where a test has no app to ask.
        pub(crate) static SPOT: std::cell::Cell<super::Spot> = const { std::cell::Cell::new(super::Spot::Told) };
        /// And whether its page is the drawing site.
        pub(crate) static ON_THE_BOARD: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    }

    thread_local! {
        /// The page of each window of a test. Without it the bus is asked.
        pub(crate) static PAGE: std::cell::RefCell<Option<Box<dyn Fn(&WmWindow) -> Option<PageNow>>>> = const { std::cell::RefCell::new(None) };
    }

    thread_local! {
        /// What stands in the line of an element of a test. Without it the bus is asked.
        pub(crate) static LINES: std::cell::RefCell<Option<Box<dyn Fn(&Element) -> Option<String>>>> = const { std::cell::RefCell::new(None) };
    }

    thread_local! {
        /// How often all parts of a field were asked for their letters, and one of them.
        pub(crate) static WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(crate) static PARTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    thread_local! {
        /// How many letters each field of a test holds. Without it the bus is asked.
        pub(crate) static LETTERS: std::cell::RefCell<Option<Box<dyn Fn() -> Option<i32>>>> = const { std::cell::RefCell::new(None) };
    }

    /// What is said to whoever asks it to take the keyboard.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Takes {
        Yes,
        No,
        NotThere,
        /// No answer comes.
        Mute,
    }

    impl Takes {
        pub(super) fn says(self) -> Option<bool> {
            match self {
                Self::Yes => Some(true),
                Self::No => Some(false),
                Self::NotThere | Self::Mute => None,
            }
        }
    }

    thread_local! {
        /// How long an app of a test takes to say once more what it shows.
        pub(crate) static LOOKS_FOR: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
    }

    thread_local! {
        /// Asks the page of a test, or its address bar, to take the keyboard.
        pub(crate) static TAKES: std::cell::RefCell<Option<Box<dyn Fn(super::Exit) -> Takes>>> = const { std::cell::RefCell::new(None) };
        /// Whether that one has it.
        pub(crate) static HAS: std::cell::RefCell<Option<Box<dyn Fn(super::Exit) -> bool>>> = const { std::cell::RefCell::new(None) };
    }

    thread_local! {
        /// Whether the page is told of in a test. Without it it is.
        pub(crate) static TELLS: std::cell::RefCell<Option<Box<dyn Fn() -> bool>>> = const { std::cell::RefCell::new(None) };
        /// The one window that shows a page in a test. Without it each does.
        pub(crate) static PAGE_IN: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
        /// Whether that window of a browser has a bar for the address in a test. Without it the bus is asked.
        pub(crate) static BAR: std::cell::RefCell<Option<Box<dyn Fn(&str) -> Option<bool>>>> = const { std::cell::RefCell::new(None) };
        /// Whether what is listed is of the browser itself.
        pub(crate) static BESIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// Whether the caret goes to the end of the field in a test. Without it the bus is asked.
        pub(crate) static CARET: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
        /// Where the caret of the field of that name is in a test and what is before it. Without it nobody asks, and a space comes up as in the Editor.
        pub(crate) static CURSOR: std::cell::RefCell<Option<Box<dyn Fn(&str) -> Option<(i32, String)>>>> = const { std::cell::RefCell::new(None) };
        /// Whether the field of a test is of a terminal. Without it the bus is asked.
        pub(crate) static TERMINAL: std::cell::Cell<Option<Terminal>> = const { std::cell::Cell::new(None) };
        /// How wide a field is.
        pub(crate) static WIDTH: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(Some(300)) };
        /// What the last look before a key says in a test. Without it nothing changed.
        pub(crate) static LAST_LOOK: std::cell::RefCell<Option<Box<dyn Fn() -> Option<bool>>>> = const { std::cell::RefCell::new(None) };
        /// The fields of the window in a test, `None` for one that does not tell. Without it there is none but the one with the keyboard.
        pub(crate) static FIELDS: std::cell::RefCell<Option<Box<dyn Fn() -> Option<Campos>>>> = const { std::cell::RefCell::new(None) };
        /// What those hold that are not the one with the keyboard, and nothing for that one.
        pub(crate) static OTHERS: std::cell::RefCell<Option<Box<dyn Fn(&ObjRef) -> Option<Option<String>>>>> = const { std::cell::RefCell::new(None) };
        /// What the field with the keyboard holds in a test. Without it the bus is asked.
        pub(crate) static SAYS: std::cell::RefCell<Option<Box<dyn Fn() -> Option<String>>>> = const { std::cell::RefCell::new(None) };
    }

    thread_local! {
        /// What each window of a test shows. Without it the bus is asked.
        pub(crate) static OLHAR: std::cell::RefCell<Option<Box<dyn Fn(&str) -> Option<Olhar>>>> = const { std::cell::RefCell::new(None) };
    }

    pub(super) fn olhar(id: &str) -> Option<Option<Olhar>> {
        OLHAR.with_borrow(|olhar| olhar.as_ref().map(|olhar| olhar(id)))
    }

    /// A field that has the keyboard, where a test says nothing of it.
    pub(crate) fn campo() -> Element {
        let mut campo = element("Texto", 0.0, 0.0, false);
        campo.states |= 1 << STATE_EDITABLE;
        campo
    }

    /// The window `id` with the page `pagina`, where the keyboard is in the field `campo`, and with `caixas` open.
    pub(crate) fn mostra(id: &str, pagina: Option<&str>, campo: Option<&Element>, caixas: &[&str]) -> Olhar {
        Olhar {
            frame: ObjRef::for_test("a", id),
            places: vec![ObjRef::for_test("a", id)],
            pagina: pagina.map(String::from),
            is_browser: pagina.is_some(),
            foco: campo.iter().map(|e| Foco {
                obj: e.obj.clone(), role: INTERACTIVE_ROLES.iter().find(|(_, label)| *label == e.role).map_or(79, |(role, _)| *role), name: e.name.clone(), rect: e.rect,
                is_field: e.is_editable(), has_lines: e.has(STATE_MULTI_LINE), states: e.states, in_page: e.page.is_some(),
            }).collect(),
            // Each by its place, and what it is called after a space. A list of suggestions is no box.
            caixas: caixas.iter().map(|said| said.split_once(' ').unwrap_or((said, ""))).map(|(path, name)| Caixa { obj: ObjRef::for_test("a", path), name: name.into(), is_box: !path.starts_with("/lista"), marks: [("/lista-livre", false), ("/lista-marcada", true)].iter().find(|(list, _)| *list == path).map(|(_, marks)| *marks) }).collect(),
        }
    }

    pub(crate) fn of_a_password(mut olhar: Olhar) -> Olhar {
        olhar.foco.iter_mut().for_each(|has| has.role = ROLE_PASSWORD);
        olhar
    }

    /// The same in a browser, also when the page tells no address.
    pub(crate) fn of_a_browser(olhar: Olhar) -> Olhar {
        Olhar { is_browser: true, ..olhar }
    }

    pub(super) fn page(win: &WmWindow) -> Option<PageNow> {
        PAGE.with_borrow(|page| page.as_ref().and_then(|page| page(win)))
    }

    pub(super) fn words() -> Option<Vec<Words>> {
        let quiet = FIELD.with_borrow(Option::is_some).then(Vec::new);
        WORDS.with_borrow_mut(|words| words.as_mut().map(|read| read())).or(quiet)
    }

    pub(crate) fn says(said: &str, notice: bool) -> Words {
        Words { obj: element(said, 0.0, 0.0, false).obj, notice, before: None, said: said.into() }
    }

    pub(super) fn field_reading() -> Option<Option<String>> {
        FIELD.with_borrow_mut(|field| field.as_mut().map(|read| read()))
    }

    #[tokio::test]
    async fn a_page_that_sleeps_is_asked_again_and_not_for_long() {
        // each one is awake from this question on; 99 never is
        async fn asks(wakes_at: &[u32], up: bool) -> (usize, u32, Duration) {
            let (asked, began) = (std::cell::Cell::new(0), Instant::now());
            let left = wake(wakes_at.to_vec(), up, |refs| {
                asked.set(asked.get() + 1);
                std::future::ready(refs.iter().map(|at| asked.get() < *at).collect())
            });
            (left.await, asked.get(), began.elapsed())
        }
        assert_eq!(asks(&[], false).await.1, 0, "nothing sleeps, nothing is asked");
        let (left, asked, _) = asks(&[2, 2, 3], false).await;
        assert_eq!((left, asked), (0, 3));
        // one that never comes costs two questions more once the page is awake
        let (left, asked, _) = asks(&[1, 99], false).await;
        assert_eq!((left, asked), (1, 3));
        // and a page that never wakes is given up
        let (left, _, took) = asks(&[99, 99], false).await;
        assert!(left == 2 && took >= WAKES && took < WAKES * 2, "{left} {took:?}");
        // nor is one that never tells, on a page that was there, waited for at every reading
        let (left, _, took) = asks(&[99], true).await;
        assert!(left == 1 && took < WAKES * 2 / 3, "{left} {took:?}");
        assert_eq!(asks(&[2, 4], true).await.0, 0, "one that is late still comes");
    }

    /// The hidden box of a terminal in a page. One that does not tell what kind of box it is may be that of a remote screen, and gets no line break.
    #[test]
    fn a_box_that_nobody_can_see_only_catches_keys() {
        for (tag, is_small, is) in [
            (Some("textarea"), Some(true), Some(true)), (Some("TEXTAREA"), None, None), (Some("textarea"), Some(false), Some(false)), (Some("div"), Some(true), Some(false)),
            (None, Some(true), Some(false)), (None, Some(false), Some(false)), (None, None, Some(false)),
        ] {
            assert_eq!(only_catches_keys(tag, is_small), is, "{tag:?} {is_small:?}");
        }
        // As browsers tell it: -1 is no width.
        for (width, is) in [(Some(-1), None), (Some(0), None), (None, None), (Some(1), Some(true)), (Some(9), Some(true)), (Some(29), Some(true)), (Some(30), Some(false)), (Some(720), Some(false))] {
            assert_eq!(is_small(width), is, "{width:?}");
        }
    }

    #[test]
    fn the_parts_of_a_text_are_in_lines_where_they_stand_so() {
        let of = |parts: &[(&str, bool)]| in_lines(parts.iter().map(|(says, is)| (says.to_string(), *is)).collect());
        assert_eq!(of(&[("um", true), ("dois", true)]), "um\ndois");
        assert_eq!(of(&[("um", false), ("dois", false), ("três", true)]), "um dois\ntrês");
        assert_eq!((of(&[("um", true)]), of(&[])), ("um".into(), String::new()));
        assert_eq!((of(&[("um", true), (PICTURE, false)]), of(&[("um", true), ("", true)])), ("um \u{fffc}".into(), "um\n".into()));
    }

    #[test]
    fn only_the_list_of_the_address_bar_is_no_page() {
        for (name, address, wanted) in [
            ("Omnibox Popup", None, true),
            ("Omnibox Popup", Some("chrome://omnibox-popup.top-chrome/"), true),
            ("Omnibox Popup", Some("https://site.com/chrome://omnibox-popup"), false),
            ("Correio", None, false),
            ("Correio", Some("chrome://settings/"), false),
        ] {
            assert_eq!(is_of_the_bar(name, address), wanted, "{name} {address:?}");
        }
    }

    #[test]
    fn a_picture_that_nobody_described_was_read() {
        let some = |said: &str| Some(said.to_string());
        assert_eq!(both_words(some(""), None, false), some(""));
        assert_eq!(both_words(some(" "), None, true), None, "its text did not come");
        assert_eq!(both_words(None, None, true), None, "it did not answer");
        assert_eq!(both_words(some("Foto"), None, true), some("Foto"));
        assert_eq!(both_words(some(""), some("oi"), true), some("oi"));
        assert_eq!(both_words(some("Ana"), some("oi"), true), some("Ana\noi"));
    }

    fn window(x: i32, y: i32, width: i32, height: i32) -> WmWindow {
        WmWindow { id: "w".into(), x, y, width, height, ..WmWindow::default() }
    }

    #[test]
    fn a_clock_a_menu_and_half_a_page_are_no_sign_that_the_window_went_on() {
        let page = |title: &str, names: &[&str]| {
            let mut scene = Scene::empty(1, None, "");
            (scene.window_id, scene.title) = ("1".into(), title.into());
            scene.elements = names.iter().enumerate().map(|(i, name)| element(name, 10.0 * i as f64, 10.0, false)).collect();
            scene
        };
        let before = page("Corrida", &["Largar", "12:31", "faltam 5 min"]);
        for (what, now, went_on) in [
            ("the same", page("Corrida", &["Largar", "12:31", "faltam 5 min"]), false),
            ("the clock", page("Corrida", &["Largar", "12:32", "faltam 4 min"]), false),
            ("the counter of the title", page("(3) Corrida", &["Largar", "12:31", "faltam 5 min"]), false),
            ("a button came", page("Corrida", &["Largar", "12:31", "faltam 5 min", "Parar"]), true),
            ("a button went away", page("Corrida", &["12:31", "faltam 5 min"]), true),
            ("another title", page("Resultado", &["Largar", "12:31", "faltam 5 min"]), true),
            ("nothing was read", page("Corrida", &[]), false),
            ("it still loads", Scene { loading: true, ..page("Corrida", &["Largar", "Parar"]) }, false),
            ("another window", Scene { window_id: "2".into(), ..page("Resultado", &["Fechar"]) }, false),
        ] {
            assert_eq!(now.went_on_since(&before), went_on, "{what}");
        }
        let mut menu = page("Corrida", &["Largar", "12:31", "faltam 5 min", "Copiar"]);
        menu.elements[3].menu = true;
        assert!(!menu.went_on_since(&before), "a menu");
        let mut moved = before.clone();
        moved.elements[0].offscreen = true;
        assert!(!moved.went_on_since(&before), "the page moved a little");
    }

    pub(crate) fn element(name: &str, x: f64, y: f64, offscreen: bool) -> Element {
        Element {
            id: 0,
            role: "button",
            name: name.into(),
            rect: Rect { x, y, w: 40.0, h: 20.0 },
            offscreen,
            states: 0,
            obj: ObjRef { bus: ":1.1".into(), path: format!("/{name}/{x}") },
            page: None,
            menu: false,
        }
    }

    /// An entry of an open menu, `x` and `y` from the corner of the menu.
    pub(crate) fn entry(name: &str, x: f64, y: f64) -> Element {
        Element { role: "menuitem", menu: true, ..element(name, x, y, false) }
    }

    /// A screen with `win` in front and others behind it: process, title and size.
    fn behind(others: &[(u32, &str, i32, i32)]) -> (WmWindow, WmState) {
        let of = |id: String, (pid, title, w, h): (u32, &str, i32, i32)| WmWindow { id, pid, title: title.into(), ..window(0, 0, w, h) };
        let win = of("front".into(), (7, "Notas", 960, 1048));
        let mut windows = vec![win.clone()];
        windows.extend(others.iter().enumerate().map(|(i, other)| of(format!("b{i}"), *other)));
        (win, WmState { windows, focused_window: Some("front".into()), ..WmState::default() })
    }

    fn twin(pid: u32, fits: bool, active: bool) -> Twin {
        Twin { name: "Notas".into(), pid: Some(pid), fits, active }
    }

    fn picks(found: &[Twin], others: &[(u32, &str, i32, i32)]) -> Option<usize> {
        let (win, wm) = behind(others);
        the_one_in_front(found, &win, &wm, |title| title == "Notas" || title.contains("Notas"))
    }

    const SAME: (u32, &str, i32, i32) = (7, "Notas", 960, 1048);
    const OTHER: (u32, &str, i32, i32) = (8, "Notas", 960, 1048);

    #[test]
    fn of_two_windows_with_one_title_only_the_one_in_front_is_read() {
        // two windows of one process: the one in use, in any order
        assert_eq!(picks(&[twin(7, true, false), twin(7, true, true)], &[SAME]), Some(1));
        assert_eq!(picks(&[twin(7, true, true), twin(7, true, false)], &[SAME]), Some(0));
        // two processes, and two sizes
        assert_eq!(picks(&[twin(8, true, false), twin(7, true, false)], &[OTHER]), Some(1));
        assert_eq!(picks(&[twin(7, false, true), twin(7, true, true)], &[SAME]), Some(1));
        // only the other one has a tree
        assert_eq!(picks(&[twin(8, true, false)], &[OTHER]), None);
        assert_eq!(picks(&[twin(7, true, false)], &[SAME]), None);
        // nothing tells them apart
        assert_eq!(picks(&[twin(7, true, false), twin(7, true, false)], &[SAME]), None);
        assert_eq!(picks(&[twin(7, true, true), twin(7, true, true)], &[SAME]), None);
        // a sandbox answers for both
        assert_eq!(picks(&[twin(90, true, false), twin(90, true, true)], &[OTHER]), Some(1));
        assert_eq!(picks(&[twin(90, true, true)], &[]), Some(0));
    }

    #[test]
    fn a_window_behind_that_says_it_is_in_use_is_not_read() {
        // the one in front has no tree, and the focus moved a moment ago
        assert_eq!(picks(&[twin(8, true, true)], &[OTHER]), None);
        assert_eq!(picks(&[twin(7, true, true)], &[SAME]), None);
        assert_eq!(picks(&[twin(90, true, true)], &[OTHER]), None);
    }

    #[test]
    fn a_part_of_the_title_is_not_enough() {
        let firefox = Twin { name: "Notas - Mozilla Firefox".into(), ..twin(8, true, false) };
        assert_eq!(picks(std::slice::from_ref(&firefox), &[(8, "Notas - Mozilla Firefox", 960, 1048)]), None);
        // its title went on meanwhile, and it is still the one of another process
        assert_eq!(picks(std::slice::from_ref(&firefox), &[(8, "Outra página", 960, 1048)]), None);
        // the title of its own window that comes a beat later
        let late = Twin { name: "Notas - carregando".into(), ..twin(7, true, false) };
        assert_eq!(picks(&[late], &[(8, "Outra página", 960, 1048)]), Some(0));
    }

    #[test]
    fn windows_of_two_sizes_are_told_apart_without_more() {
        assert_eq!(picks(&[twin(7, true, false), twin(7, false, false)], &[(7, "Notas", 600, 400)]), Some(0));
        assert_eq!(picks(&[twin(7, true, false)], &[(7, "Notas", 600, 400)]), Some(0));
        // only the one of the other size has a tree
        assert_eq!(picks(&[twin(7, false, true)], &[(7, "Notas", 600, 400)]), None);
    }

    /// Values measured on `lume-comp`: Chrome draws a 10 px shadow and gets a 32 px titlebar.
    #[test]
    fn maps_chrome_surface_to_global() {
        let m = WindowMapping::derive(&window(214, 100, 852, 532), (0, 0, 872, 520)).unwrap();
        assert_eq!((m.inset, m.titlebar), (10.0, 32.0));
        assert_eq!(m.to_global((110, 147, 120, 40), 1.0).center(), (374.0, 289.0));
        assert_eq!(m.to_surface((374.0, 289.0), 1.0), (170, 167));
    }

    #[test]
    fn maps_firefox_surface_to_global() {
        let m = WindowMapping::derive(&window(0, 0, 1280, 800), (0, 0, 1280, 768)).unwrap();
        assert_eq!((m.inset, m.titlebar), (0.0, 32.0));
        assert_eq!(m.to_global((300, 285, 400, 36), 1.0).center(), (500.0, 335.0));
    }

    /// Measured on a floating Firefox at scale 1.5: the search field of the page is drawn at
    /// (305, 176) although the app says (165, 130) in a window whose client area is at (160, 66).
    #[test]
    fn discounts_the_offset_of_a_floating_firefox() {
        let m = WindowMapping::derive(&window(160, 34, 1280, 932), (20, 20, 1280, 900)).unwrap();
        assert_eq!((m.content.x, m.content.y), (160.0, 66.0));
        let field = m.to_global((165, 130, 420, 34), 1.0);
        assert_eq!((field.x, field.y), (305.0, 176.0));
        assert_eq!(m.to_surface(field.center(), 1.5), (563, 221));
    }

    /// Measured on Chrome at scale 1.5: the toolbar comes in logical pixels, the page in device ones.
    #[test]
    fn reads_a_scaled_chromium_page_in_device_pixels() {
        let frame = (0, 0, 1038, 654);
        let unit = page_unit((15, 145, 1527, 821), frame, 1.5);
        assert_eq!(unit, 1.5);
        let m = WindowMapping::derive(&window(291, 125, 1018, 666), frame).unwrap();
        let link = m.to_global((890, 189, 165, 27), unit);
        assert_eq!((link.x.round(), link.y.round(), link.w), (874.0, 273.0, 110.0));
        // Electron: the page is the whole window.
        assert_eq!(page_unit((0, 0, 1440, 930), (0, 0, 960, 620), 1.5), 1.5);
        // A page that already fits the window is in logical pixels.
        assert_eq!(page_unit((10, 97, 1018, 547), frame, 1.5), 1.0);
    }

    #[test]
    fn measures_a_scroll_by_what_moved() {
        let before = [Some((10.0, 20.0)), Some((10.0, 400.0)), Some((10.0, 500.0)), Some((0.0, 9.0))];
        let after = [Some((10.0, 20.0)), Some((10.0, 340.0)), Some((10.0, 440.0)), None];
        assert_eq!(travel(&before, &after, false), Some(60.0));
        assert_eq!(travel(&before, &before, false), Some(0.0));
        assert_eq!(travel(&before, &after, true), Some(0.0));
        assert_eq!(travel(&before, &[None, None, None, None], false), None);
    }

    #[test]
    fn refuses_to_guess_when_geometry_disagrees() {
        assert!(WindowMapping::derive(&window(0, 0, 1280, 800), (0, 0, 640, 480)).is_none());
        assert!(WindowMapping::derive(&window(0, 0, 0, 0), (0, 0, 640, 480)).is_none());
    }

    #[test]
    fn a_site_is_its_scheme_and_host() {
        assert_eq!(site_of("https://a.com/x?y"), Some("https://a.com"));
        assert_eq!(site_of("https://a.com"), site_of("https://a.com/b"));
        assert_ne!(site_of("https://a.com.evil.com/"), site_of("https://a.com/"));
        for none in ["javascript:x()", "file:///etc/passwd", "mailto:a@b.c", "https:///x", ""] {
            assert_eq!(site_of(none), None, "{none}");
        }
    }

    #[test]
    fn ids_are_unique_per_revision_and_in_reading_order() {
        let found = vec![
            element("baixo", 10.0, 300.0, false),
            element("fora", 10.0, 2000.0, true),
            element("topo", 10.0, 10.0, false),
            element("topo", 10.0, 10.0, false),
        ];
        let first = arrange(found.clone(), 1);
        let names: Vec<_> = first.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["topo", "baixo", "fora"]);
        let second = arrange(found, 2);
        assert!(first.iter().all(|a| second.iter().all(|b| a.id != b.id)));
    }

    /// "New Game" opened a menu with a second "Medium", and the model clicked on the old one.
    #[test]
    fn tells_a_menu_entry_from_the_button_with_the_same_name() {
        let mut before = Scene::empty(1, None, "");
        before.elements =
            arrange(vec![element("Medium", 10.0, 10.0, false), element("New Game", 10.0, 300.0, false)], 1);
        let mut after = Scene::empty(2, None, "");
        after.elements = arrange(
            vec![
                element("Medium", 10.0, 12.0, false),
                element("New Game", 10.0, 300.0, false),
                element("Medium", 10.0, 340.0, false),
                element("Expert", 10.0, 380.0, false),
                element("fora", 10.0, 2000.0, true),
            ],
            2,
        );
        let new = after.appeared_since(&before);
        let new: Vec<_> = new.iter().map(|e| (e.name.as_str(), e.rect.y)).collect();
        assert_eq!(new, [("Medium", 340.0), ("Expert", 380.0)]);
        assert!(before.appeared_since(&before).is_empty());
    }

    #[test]
    fn notices_an_id_that_belongs_to_something_else() {
        let button = element("+ Nova nota", 0.0, 0.0, false);
        assert!(button.is_called("Nova nota") && button.is_called("button \"+ Nova nota\""));
        assert!(button.is_called("") && !button.is_called("Nova pasta"));
        let icon = element("🔍", 0.0, 0.0, false);
        assert!(icon.is_called("lupa"), "a name without letters proves nothing");
    }

    /// Chromium writes the shortcut in the name of the entry, and nobody says it.
    #[test]
    fn a_menu_entry_answers_to_its_name_without_the_shortcut() {
        let mut scene = Scene::empty(1, None, "");
        let names = ["Back Alt+Left Arrow", "Reload Ctrl+R", "Save as… Ctrl+S", "Open in reading mode Alt+Shift+R", "Zoom in Ctrl++",
            "Voltar Alt+Seta para a esquerda", "Close", "Close Ctrl+W", "Print Ctrl+P", "Print… Ctrl+Shift+P", "Paste Ctrl+V as text", "Notes C+R", "Alt+Tab", "Cast…"];
        scene.elements = names.iter().map(|name| entry(name, 0.0, 0.0)).collect();
        scene.elements.push(element("Reload", 10.0, 10.0, false));
        for (said, found) in [
            ("Reload", vec!["Reload Ctrl+R"]),
            ("reload ctrl+r", vec!["Reload Ctrl+R"]),
            ("Save as…", vec!["Save as… Ctrl+S"]),
            ("Save as...", vec!["Save as… Ctrl+S"]),
            ("save as", vec!["Save as… Ctrl+S"]),
            ("Back", vec!["Back Alt+Left Arrow"]),
            ("Voltar", vec!["Voltar Alt+Seta para a esquerda"]),
            ("Open in reading mode", vec!["Open in reading mode Alt+Shift+R"]),
            ("Zoom in", vec!["Zoom in Ctrl++"]),
            ("Cast", vec!["Cast…"]),
            ("Alt+Tab", vec!["Alt+Tab"]),
            // It is called just so.
            ("Close", vec!["Close"]),
            // Two of them, so nobody knows which.
            ("Print", vec!["Print Ctrl+P", "Print… Ctrl+Shift+P"]),
            ("Close Ctrl+W", vec!["Close Ctrl+W"]),
            // Any other word at the end is part of the name.
            ("Paste", vec![]),
            ("Notes", vec![]),
            ("Open", vec![]),
            ("Save", vec![]),
        ] {
            assert_eq!(scene.entries_called(said).map(|e| e.name.as_str()).collect::<Vec<_>>(), found, "{said}");
        }
    }

    #[test]
    fn name_lookup_rejects_ambiguity() {
        let mut scene = Scene::empty(1, None, "");
        scene.elements = vec![
            element("Buscar produtos", 0.0, 0.0, false),
            element("Comprar", 0.0, 50.0, false),
            element("Comprar", 0.0, 90.0, false),
        ];
        assert_eq!(scene.find_by_name("buscar  PRODUTOS").unwrap().name, "Buscar produtos");
        assert_eq!(scene.find_by_name("buscar").unwrap().name, "Buscar produtos");
        assert!(scene.find_by_name("comprar").is_none());
    }

    /// A page of a browser that knows its address by one name, and leaves the others empty.
    struct Page(&'static str);

    #[zbus::interface(name = "org.a11y.atspi.Document")]
    impl Page {
        fn get_attribute_value(&self, name: &str) -> String {
            if name == self.0 { "http://app.test/a".into() } else { String::new() }
        }
    }

    /// One thing of an app: what it is, what it says, and what a search in it finds, pages and fields.
    #[derive(Clone, Default)]
    struct Thing {
        role: u32,
        name: &'static str,
        is_editable: bool,
        is_focused: bool,
        above: &'static str,
        boxes: &'static [&'static str],
        pages: &'static [&'static str],
        fields: &'static [&'static str],
    }

    fn refs(paths: &[&str]) -> Vec<(String, OwnedObjectPath)> {
        paths.iter().map(|path| (":1.1".to_string(), OwnedObjectPath::try_from(path.to_string()).unwrap())).collect()
    }

    struct Named(Thing);

    #[zbus::interface(name = "org.a11y.atspi.Accessible")]
    impl Named {
        fn get_role(&self) -> u32 {
            self.0.role
        }

        fn get_state(&self) -> Vec<u32> {
            vec![u32::from(self.0.is_editable) << STATE_EDITABLE | u32::from(self.0.is_focused) << STATE_FOCUSED, 0]
        }

        #[zbus(property)]
        fn name(&self) -> String {
            self.0.name.into()
        }

        #[zbus(property)]
        fn parent(&self) -> (String, OwnedObjectPath) {
            refs(&[self.0.above]).remove(0)
        }
    }

    struct Searched(Thing);

    type Rule = (Vec<i32>, i32, std::collections::HashMap<String, String>, i32, Vec<i32>, i32, Vec<String>, i32, bool);

    #[zbus::interface(name = "org.a11y.atspi.Collection")]
    impl Searched {
        fn get_matches(&self, rule: Rule, _sort: u32, _count: i32, _all: bool) -> Vec<(String, OwnedObjectPath)> {
            // Of any role are the fields. None of these is told to be in sight.
            let wants_fields = rule.4 == [-1; 5] && rule.0[0] as u32 == 1 << STATE_EDITABLE;
            let wants_boxes = !wants_fields && rule.4[0] & 1 << POPUP_ROLES[1] != 0;
            refs(if wants_fields { self.0.fields } else if wants_boxes { self.0.boxes } else { self.0.pages })
        }
    }

    /// An app made of `things` at the other end of a private socket, and the end of the Dive.
    async fn app_of(things: &[(&'static str, Thing)]) -> (zbus::Connection, zbus::Connection) {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut app = zbus::connection::Builder::async_io_unix_stream(theirs).server(zbus::Guid::generate()).unwrap().p2p();
        for (path, thing) in things {
            app = app.serve_at(*path, Named(thing.clone())).unwrap().serve_at(*path, Searched(thing.clone())).unwrap();
        }
        let dive = zbus::connection::Builder::async_io_unix_stream(ours).p2p().build();
        let (app, dive) = tokio::join!(app.build(), dive);
        (app.unwrap(), dive.unwrap())
    }

    #[tokio::test]
    async fn the_last_look_sees_a_new_box_and_a_field_that_lost_the_keyboard() {
        let at = |path: &str| ObjRef::for_test(":1.1", path);
        let field = Element { obj: at("/field"), ..campo() };
        for (name, is_focused, boxes, known, is) in [
            ("same", true, &[][..], None, Some(true)),
            ("box", true, &["/box"], None, Some(false)),
            ("box-that-was-there", true, &["/box"], Some("/box"), Some(true)),
            ("lost-the-keyboard", false, &[], None, Some(false)),
            ("gone", true, &[], Some("/box"), Some(true)),
            ("the-window-is-a-box", true, &["/window"], None, Some(true)),
            ("a-box-over-that", true, &["/window", "/box"], None, Some(false)),
        ] {
            let window = Thing { above: "/root", boxes, ..Thing::default() };
            let (_app, dive) = app_of(&[("/window", window), ("/field", Thing { is_editable: true, is_focused, above: "/window", ..Thing::default() })]).await;
            let mut was = Olhar { frame: at("/window"), places: vec![at("/window")], ..mostra("1", None, Some(&field), &[]) };
            was.caixas.extend(known.map(|path| Caixa { obj: at(path), name: String::new(), is_box: true, marks: None }));
            assert_eq!(is_as_it_was(&dive, &was).await, is, "{name}");
            // One that does not answer for a place says nothing.
            was.places.push(at("/nowhere"));
            assert_eq!(is_as_it_was(&dive, &was).await, None, "{name}");
        }
    }

    #[tokio::test]
    async fn the_fields_of_a_page_are_found_in_its_frames_and_none_of_a_password() {
        const ENTRY: u32 = 79;
        let field = |name, above| Thing { role: ENTRY, name, is_editable: true, above, ..Thing::default() };
        let page = |above, pages, fields| Thing { role: DOCUMENT_ROLES[2], above, pages, fields, ..Thing::default() };
        let things = [
            ("/browser", Thing { above: "/root", pages: &["/page"], fields: &["/bar"], ..Thing::default() }),
            ("/app", Thing { above: "/root", fields: &["/bar"], ..Thing::default() }),
            ("/bar", field("Endereço", "/app")),
            ("/page", page("/browser", &["/framed"], &["/subject", "/editor", "/paragraph", "/password", "/card"])),
            ("/subject", field("Assunto", "/page")),
            ("/editor", field("Corpo", "/page")),
            ("/paragraph", Thing { role: 73, ..field("", "/editor") }),
            ("/password", Thing { role: ROLE_PASSWORD, ..field("Senha", "/page") }),
            ("/card", field("Número do cartão", "/page")),
            ("/framed", Thing { is_editable: true, ..page("/page", &[], &["/line"]) }),
        ];
        let (_app, dive) = app_of(&things).await;
        let at = |path: &str| ObjRef::for_test(":1.1", path);
        for (window, is_browser, fields) in [("/browser", true, Some(&["/subject", "/editor", "/framed"][..])), ("/app", false, Some(&["/bar"][..])), ("/app", true, None)] {
            let found = fields_in(&dive, &at(window), is_browser).await;
            assert_eq!(found, fields.map(|fields| Campos { all: fields.iter().copied().map(at).collect(), is_all: true }), "{window} {is_browser}");
        }
    }

    #[tokio::test]
    async fn the_address_of_a_page_is_read_in_chromium_and_in_firefox() {
        for (known_as, expected) in [("URI", Some("http://app.test/a")), ("DocURL", Some("http://app.test/a")), ("Other", None)] {
            // Two ends of a private socket: no bus of the session is involved.
            // Of std, whose way in is there with and without the "tokio" that the other programs give zbus.
            let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            let guid = zbus::Guid::generate();
            let app = zbus::connection::Builder::async_io_unix_stream(theirs).server(guid).unwrap().p2p();
            let app = app.serve_at("/page", Page(known_as)).unwrap().build();
            let dive = zbus::connection::Builder::async_io_unix_stream(ours).p2p().build();
            let (app, dive) = tokio::join!(app, dive);
            let (_app, dive) = (app.unwrap(), dive.unwrap());
            let page = ObjRef { bus: ":1.1".into(), path: "/page".into() };
            assert_eq!(address(&dive, &page).await.as_deref(), expected, "{known_as}");
        }
    }
}
