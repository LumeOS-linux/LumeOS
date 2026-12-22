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
use lume_dive_core::config::DiveConfig;
use lume_wm::{WmState, WmWindow};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::brake::Brake;
use crate::privacy;

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const TEXT: &str = "org.a11y.atspi.Text";
const COLLECTION: &str = "org.a11y.atspi.Collection";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";

/// Coordinates relative to the client's toplevel surface (`ATSPI_COORD_TYPE_WINDOW`).
const COORD_WINDOW: u32 = 1;
const SCROLL_ANYWHERE: u32 = 6;

/// One slow application must never hold a turn hostage.
const CALL_TIMEOUT: Duration = Duration::from_millis(250);
const BUILD_TIMEOUT: Duration = Duration::from_millis(1200);
const MAX_MATCHES: i32 = 600;
const MAX_LISTED: usize = 180;
const PARALLEL_CALLS: usize = 48;

// AtspiStateType bits.
const STATE_BUSY: u32 = 3;
const STATE_CHECKED: u32 = 4;
const STATE_DEFUNCT: u32 = 6;
const STATE_EDITABLE: u32 = 7;
const STATE_EXPANDED: u32 = 10;
const STATE_FOCUSED: u32 = 12;
const STATE_SELECTED: u32 = 23;
const STATE_SHOWING: u32 = 25;
const STATE_VISIBLE: u32 = 30;

const ROLE_PASSWORD: u32 = 40;
/// `DOCUMENT_FRAME`, `DOCUMENT_TEXT`, `DOCUMENT_WEB`, `DOCUMENT_EMAIL`.
const DOCUMENT_ROLES: &[u32] = &[82, 94, 95, 96];
/// Alert, dialog, menu, popup menu, window, list box: surfaces that open above the page.
const POPUP_ROLES: &[u32] = &[2, 16, 33, 41, 69, 98];
/// Filler, layered pane, panel, root pane: views that only hold other views.
const CONTAINER_ROLES: &[u32] = &[20, 30, 39, 46];

/// First word of the toolbar button that replaces "Reload" while a page arrives.
const STOP_WORDS: &[&str] = &["stop", "parar", "interromper", "detener", "cancel"];
/// Scenes whose ids still work. Waiting for a page takes several looks, and the model answers with
/// an id of the list it got before them.
const RECENT_SCENES: usize = 40;
/// New or gone elements named after an action. More than that is another page, not a menu.
const MAX_NEWS: usize = 16;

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

/// Stable D-Bus address of an accessible object.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObjRef {
    bus: String,
    path: String,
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
}

impl Element {
    /// Whether `name` can be this element. Models shorten long names and drop symbols.
    pub fn is_called(&self, name: &str) -> bool {
        let letters = |s: &str| -> String {
            s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
        };
        let said = letters(name);
        // The model only knows a name without its addresses.
        [&self.name, &privacy::without_addresses(&self.name)].iter().any(|name| {
            let mine = letters(name);
            said.is_empty() || mine.is_empty() || mine.contains(&said) || said.contains(&mine)
        })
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
    /// The page is still arriving, so what is listed may be the old page or half of the new one.
    pub loading: bool,
    /// The names of its pages, side bars and popups: an extension has no tab of its own.
    #[serde(skip)]
    pub(crate) documents: Vec<String>,
    /// Where its pages are.
    #[serde(skip)]
    addresses: Vec<String>,
    /// A page or a popup in it did not say where it is, and may be of an extension: there is no picture of it.
    #[serde(skip)]
    pub(crate) unsure: bool,
    /// Something private is open in the window: a tab, a side bar, a popup or a menu. Then nothing of the
    /// window is here, and there is no picture of it. The button of a password manager that is always
    /// in the bar is only left out of the list.
    pub private_tab: bool,
    pub build_ms: u64,
    #[serde(skip)]
    frame: Option<ObjRef>,
    #[serde(skip)]
    toolkit: Option<String>,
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

impl Scene {
    /// A window that is not to be read. Of a page in a browser only what it is is told, for its title may
    /// say more.
    fn unread(rev: u32, win: &WmWindow, config: &DiveConfig) -> Self {
        let title = privacy::command_page(win, config).unwrap_or_default();
        Self { title, ..Self::empty(rev, Some(win), privacy::NOT_LOOKED_AT) }
    }

    pub(crate) fn empty(rev: u32, win: Option<&WmWindow>, note: impl Into<String>) -> Self {
        Self {
            rev,
            window_id: win.map(|w| w.id.clone()).unwrap_or_default(),
            app_id: win.map(|w| w.app_id.clone()).unwrap_or_default(),
            title: win.map(privacy::title).unwrap_or_default(),
            mapping: None,
            elements: Vec::new(),
            note: Some(note.into()),
            loading: false,
            documents: Vec::new(),
            addresses: Vec::new(),
            unsure: false,
            private_tab: false,
            build_ms: 0,
            frame: None,
            toolkit: None,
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

    /// The field that has the keyboard, if the app says so.
    pub fn focused_field(&self) -> Option<&Element> {
        self.elements.iter().find(|e| e.has(STATE_FOCUSED) && e.is_editable())
    }

    /// Whether the window shows something private, such as a password manager in the side bar.
    pub fn shows_tab(&self, matches: impl Fn(&str) -> bool) -> bool {
        // Whatever its role: a side bar with the tabs has items.
        self.elements.iter().any(|e| e.has(STATE_SELECTED) && matches(&e.name))
    }

    /// Whether a field for a password or for a code that is good once is on the screen: a picture would have what is
    /// in it. A code in the middle of a text, as in a mail, is not noticed.
    pub(crate) fn asks_for_a_secret(&self) -> bool {
        const CODES: [&str; 14] = [
            "one-time", "one time", "otp", "2fa", "verification code", "security code", "código de verificação", "codigo de verificacao", "código de segurança",
            "codigo de seguranca", "código de acesso", "cvv", "cvc", "token",
        ];
        let is_a_code = |e: &Element| e.is_editable() && CODES.iter().any(|code| e.name.to_lowercase().contains(code));
        self.elements.iter().any(|e| !e.offscreen && (e.is_password() || is_a_code(e)))
    }

    /// Of a browser only the page in front is told, and of its own controls only what a tab behind it has no
    /// name on. A second page on the screen, next to the one the title is of, hides both when it runs commands.
    pub(crate) fn only_the_page_in_front(&mut self, config: &DiveConfig) {
        const OWN: [&str; 9] = ["button", "toggle", "switch", "entry", "password", "checkbox", "radio", "combo", "menuitem"];
        if self.shows_tab(|name| privacy::is_command_page(name, config)) {
            *self = Self { private_tab: true, ..Self::empty(self.rev, None, "no focused window") };
            return;
        }
        let all = self.elements.len();
        self.elements.retain(|e| e.page.is_some() || OWN.contains(&e.role) || e.role == "tab" && e.has(STATE_SELECTED));
        if self.elements.len() < all {
            number(&mut self.elements, self.rev);
        }
    }

    /// Takes out what is private: a button or a tab nobody looks at loses its place in the list, which is
    /// numbered again, and with something of it open nothing of the window is left.
    pub(crate) fn hide_private(&mut self, config: &DiveConfig) {
        let private = |name: &str| privacy::is_private_name(name, config);
        // The menu of its button has no name of its own, only entries.
        let in_a_menu = |e: &Element| e.role.contains("menu") && private(&e.name);
        let of_an_extension = self.addresses.iter().any(|address| privacy::is_an_extension(address));
        if of_an_extension || self.shows_tab(private) || self.documents.iter().any(|name| private(name)) || self.elements.iter().any(in_a_menu) {
            *self = Self { private_tab: true, ..Self::empty(self.rev, None, "no focused window") };
        }
        let all = self.elements.len();
        self.elements.retain(|e| !private(&e.name));
        if self.elements.len() < all {
            number(&mut self.elements, self.rev);
        }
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
        let told = |e: &&Element| normalize(&privacy::without_addresses(&e.name));
        let mut exact = self.elements.iter().filter(|e| normalize(&e.name) == wanted || told(e) == wanted);
        match (exact.next(), exact.next()) {
            (Some(one), None) => return Some(one),
            (Some(_), Some(_)) => return None,
            _ => {}
        }
        let mut partial = self.elements.iter().filter(|e| normalize(&e.name).contains(&wanted) || told(e).contains(&wanted));
        match (partial.next(), partial.next()) {
            (Some(one), None) => Some(one),
            _ => None,
        }
    }

    /// Elements under a global point, smallest first.
    fn elements_at(&self, x: f64, y: f64) -> Vec<&Element> {
        let mut under: Vec<&Element> =
            self.elements.iter().filter(|e| !e.offscreen && e.rect.contains(x, y)).collect();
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
            out.push_str(&format!("{} {} {:?} @{px:.0},{py:.0}", e.id, e.role, privacy::without_addresses(&e.name)));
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
            let name: String = privacy::without_addresses(&e.name).chars().take(50).collect();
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
    /// Until when the browsers are not asked which of their windows are incognito.
    browsers_rest_until: Option<Instant>,
    /// What a test puts in every window that is read.
    #[cfg(test)]
    made_up: Option<(Vec<Element>, Vec<String>)>,
}

/// Long-lived AT-SPI client. Cloning shares the connection and the scene history.
#[derive(Clone, Default)]
pub struct SceneClient {
    inner: Arc<Mutex<ClientState>>,
}

impl SceneClient {
    /// Tells toolkits that an accessibility client is present. Session-scoped: it is never
    /// written to disk and disappears at logout.
    pub async fn enable_session_accessibility() -> Result<(), String> {
        crate::session::reach("accessibility bus")?;
        let session = zbus::Connection::session().await.map_err(|e| e.to_string())?;
        session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.freedesktop.DBus.Properties"),
                "Set",
                &("org.a11y.Status", "IsEnabled", zbus::zvariant::Value::from(true)),
            )
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// The processes that show the file dialogs of the desktop: whoever answers for the portal owns
    /// its name on the session bus, whatever the program is called. `None` when the bus does not say.
    /// With the process of the portal itself, when it runs.
    pub async fn portal_programs() -> Option<(Vec<u32>, Option<u32>)> {
        static BUS: Mutex<Option<zbus::Connection>> = Mutex::const_new(None);
        crate::session::reach("session bus").ok()?;
        let owners = async {
            let mut kept = BUS.lock().await;
            // Taken out, so that a connection that gave no answer is not asked again.
            let bus = match kept.take() {
                Some(bus) => bus,
                None => zbus::Connection::session().await.ok()?,
            };
            let names = zbus::fdo::DBusProxy::new(&bus).await.ok()?;
            let mut owners = Vec::new();
            for name in names.list_names().await.ok()? {
                if name.starts_with("org.freedesktop.impl.portal.desktop.") {
                    owners.push(names.get_connection_unix_process_id(name.into_inner().into()).await);
                }
            }
            let owners = owners_of(owners)?;
            let portal = owners_of(vec![names.get_connection_unix_process_id("org.freedesktop.portal.Desktop".try_into().ok()?).await])?;
            *kept = Some(bus);
            Some((owners, portal.first().copied()))
        };
        tokio::time::timeout(BUILD_TIMEOUT, owners).await.ok().flatten()
    }

    async fn connection(&self) -> Result<zbus::Connection, String> {
        // A test must never read the windows of whoever runs it.
        if cfg!(test) {
            return Err("no accessibility bus in tests".into());
        }
        if let Some(conn) = &self.inner.lock().await.conn {
            return Ok(conn.clone());
        }
        // Nobody waits for the state meanwhile, and a bus that does not answer holds up nobody for long.
        let conn = tokio::time::timeout(BUILD_TIMEOUT, connect()).await.map_err(|_| "accessibility bus does not answer")??;
        self.inner.lock().await.conn = Some(conn.clone());
        Ok(conn)
    }

    /// Builds the scene for the focused window. Never fails: problems end up in `Scene::note`.
    /// A private window is never read: the scene is the one of a screen without a window. A terminal or
    /// an app that commands agents is not read either; of it only the app is told.
    pub async fn build(&self, wm: &WmState, config: &DiveConfig) -> Arc<Scene> {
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
            .or_else(|| wm.windows.iter().find(|w| w.focused))
            .filter(|w| !privacy::is_private(w, config));
        let hidden: Vec<&WmWindow> = wm.windows.iter().filter(|w| privacy::why_unseen(w, config).is_some()).collect();
        let mut scene = match win {
            None => Scene::empty(rev, None, "no focused window"),
            Some(win) if privacy::runs_commands(win, config) => Scene::unread(rev, win, config),
            Some(win) => match tokio::time::timeout(BUILD_TIMEOUT, self.build_for(rev, win, wm, &hidden)).await {
                Ok(Ok(scene)) => scene,
                Ok(Err(note)) => Scene::empty(rev, Some(win), note),
                Err(_) => Scene::empty(rev, Some(win), "accessibility query timed out"),
            },
        };
        if let Some(win) = win.filter(|_| scene.mapping.is_some()) {
            // The tab may be another one by now, and its address says what its title did not.
            privacy::know_page(win, &scene.addresses, config);
            if privacy::runs_commands(win, config) {
                scene = Scene::unread(rev, win, config);
            }
        }
        if win.is_some_and(privacy::is_browser) {
            scene.only_the_page_in_front(config);
        }
        scene.hide_private(config);
        scene.build_ms = started.elapsed().as_millis() as u64;
        let scene = Arc::new(scene);
        let mut st = self.inner.lock().await;
        if scene.note.as_deref().is_some_and(|n| n.contains("bus")) {
            // Reconnect next time: the accessibility bus may have restarted.
            st.conn = None;
        }
        // What was read of a window that is private now, or gone, is forgotten.
        let told = |s: &Arc<Scene>| wm.windows.iter().any(|w| w.id == s.window_id && privacy::why_unseen(w, config).is_none());
        st.recent.retain(told);
        st.recent.push(Arc::clone(&scene));
        if st.recent.len() > RECENT_SCENES {
            st.recent.remove(0);
        }
        scene
    }

    /// One that finds these in every window it reads.
    #[cfg(test)]
    pub(crate) fn made_up(elements: Vec<Element>, documents: &[&str]) -> Self {
        let made_up = Some((elements, documents.iter().map(|d| d.to_string()).collect()));
        Self { inner: Arc::new(Mutex::new(ClientState { made_up, ..ClientState::default() })) }
    }

    /// The same connection with nothing of the windows read so far. The ids go on, so an old one is no
    /// element of a new scene.
    pub(crate) async fn forgetting(&self) -> Self {
        let st = self.inner.lock().await;
        Self { inner: Arc::new(Mutex::new(ClientState { conn: st.conn.clone(), rev: st.rev, ..ClientState::default() })) }
    }

    /// Finds out what the compositor does not say of the windows of `wm`: which are of the portal, and
    /// which browser windows are incognito. Returns whether it had to ask the browsers, which takes a moment.
    pub async fn learn(&self, wm: &WmState) -> bool {
        if crate::session::reach("session bus").is_ok() && privacy::has_new_program(wm) {
            privacy::know_portals(wm, Self::portal_programs().await);
        }
        self.learn_browsers(wm).await
    }

    /// Tells common browser windows from incognito ones, which only the accessibility tree does. Only the
    /// browsers are asked. One that lets it run out of time is left alone for a moment, and stays private.
    async fn learn_browsers(&self, wm: &WmState) -> bool {
        const REST: Duration = Duration::from_secs(2);
        let pids = privacy::browsers_to_tell(wm);
        // A test must never read the windows of whoever runs it.
        if pids.is_empty() || cfg!(test) {
            return false;
        }
        if self.inner.lock().await.browsers_rest_until.is_some_and(|until| Instant::now() < until) {
            privacy::learn(wm, None);
            return false;
        }
        let read = async { frames_of(&self.connection().await?, Some(&pids)).await };
        let read = tokio::time::timeout(BUILD_TIMEOUT, read).await;
        self.inner.lock().await.browsers_rest_until = read.is_err().then(|| Instant::now() + REST);
        let frames = read.ok().and_then(Result::ok);
        let named = frames.as_ref().map(|frames| frames.iter().map(|(_, name, pid)| (*pid, name.as_str())).collect::<Vec<_>>());
        privacy::learn(wm, named.as_deref());
        true
    }

    pub async fn latest(&self) -> Option<Arc<Scene>> {
        self.inner.lock().await.recent.last().cloned()
    }

    /// Finds an id in the recent scenes (ids are unique across them).
    pub async fn lookup(&self, id: u32) -> Option<(Arc<Scene>, Element)> {
        let st = self.inner.lock().await;
        st.recent
            .iter()
            .rev()
            .find_map(|s| s.find(id).map(|e| (Arc::clone(s), e.clone())))
    }

    async fn build_for(&self, rev: u32, win: &WmWindow, wm: &WmState, hidden: &[&WmWindow]) -> Result<Scene, String> {
        #[cfg(test)]
        if let Some((elements, documents)) = self.inner.lock().await.made_up.clone() {
            let addresses = documents.iter().filter(|d| d.contains("://")).cloned().collect();
            let mapping = WindowMapping::derive(win, (0, 0, win.width, win.height));
            let unsure = documents.iter().any(|d| d == "no address");
            return Ok(Scene { elements: arrange(elements, rev), documents, addresses, unsure, mapping, note: None, ..Scene::empty(rev, Some(win), "") });
        }
        let conn = self.connection().await?;
        let frames = frames_of(&conn, None).await?;
        let frame = find_frame(&frames, win, wm, hidden)
            .ok_or_else(|| format!("'{}' exposes no accessibility tree", win.app_id))?;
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
        let page_scale = if chromium { output_scale(wm, win) } else { 1.0 };
        let (refs, pages) = find_interactive(&conn, &frame, outer, page_scale).await?;
        let found: Vec<Element> = stream::iter(refs)
            .map(|(obj, page)| read_element(&conn, obj, page, mapping))
            .buffered(PARALLEL_CALLS)
            .filter_map(|e| async move { e })
            .collect()
            .await;
        let elements = arrange(found, rev);
        let mut documents: Vec<String> = join_all(pages.iter().map(|page| property(&conn, page, "Name"))).await.into_iter().flatten().collect();
        // The popup of an extension is one more window for the accessibility tree, and none for the compositor.
        documents.extend(frames.iter().filter(|(f, name, pid)| f.bus == frame.bus && !may_be_of(hidden, *pid, name)).map(|(_, name, _)| name.clone()));
        let addresses: Vec<String> = join_all(pages.iter().map(|page| address_of(&conn, page))).await.into_iter().flatten().collect();
        if chromium && addresses.len() < pages.len() {
            // Every page of Chromium says where it is. One that did not may be the side panel of an extension.
            return Err("a page did not say what it is".into());
        }
        let note = elements.is_empty().then(|| "tree has no interactive elements".to_string());
        let browser = chromium || toolkit.as_deref() == Some("Gecko");
        let busy = join_all(pages.iter().map(|page| read_states(&conn, page))).await;
        let loading = busy.into_iter().flatten().any(|s| s >> STATE_BUSY & 1 == 1)
            || browser && elements.iter().any(is_stop_button);
        Ok(Scene {
            rev,
            window_id: win.id.clone(),
            app_id: win.app_id.clone(),
            title: privacy::title(win),
            mapping: Some(mapping),
            elements,
            note,
            loading,
            documents,
            unsure: browser && (pages.is_empty() || addresses.len() < pages.len()),
            addresses,
            private_tab: false,
            build_ms: 0,
            frame: Some(frame),
            toolkit,
        })
    }

    /// The element that really is under a global point. Boxes overlap: on amazon.com.br the category
    /// list reaches under the search field and is smaller, so the smallest box is the wrong one.
    pub async fn element_under(&self, scene: &Scene, wm: &WmState, (x, y): (f64, f64)) -> Option<Element> {
        let under = scene.elements_at(x, y);
        let smallest = under.first().copied()?.clone();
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
        brake: Option<&Brake>,
    ) -> Result<LiveTarget, String> {
        let conn = self.connection().await?;
        let win = window_in_sight(wm, &scene.window_id)?;
        let frame = proven_frame(&conn, scene, win, wm).await?;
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
            let brake = brake.ok_or("element is out of view")?;
            brake.check()?;
            let _ = call(&conn, &element.obj, COMPONENT, "ScrollTo", &(SCROLL_ANYWHERE,)).await;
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

        // The bounding-box centre of a wrapped link can be empty space, so ask the app what is
        // really under each candidate and take the first point owned by the element.
        let (cx, cy) = visible.center();
        let dx = (visible.w / 2.0 - 1.0).clamp(0.0, 10.0);
        let dy = (visible.h / 2.0 - 1.0).clamp(0.0, 8.0);
        let candidates = [
            (cx, cy),
            (visible.x + dx, visible.y + dy),
            (visible.x + visible.w - dx, visible.y + visible.h - dy),
        ];
        let mut covered_by = None;
        let mut answered = false;
        for point in candidates {
            let (sx, sy) = mapping.to_surface(point, hit_scale);
            match hit_test(&conn, frame, element, sx, sy).await {
                HitTest::Same => {
                    return Ok(LiveTarget {
                        rect,
                        point,
                        hit_test: "pass",
                        covered_by: None,
                        scrolled,
                    });
                }
                HitTest::Other(name) => {
                    answered = true;
                    covered_by.get_or_insert(name);
                }
                HitTest::Unknown => {}
            }
        }
        Ok(LiveTarget {
            rect,
            point: (cx, cy),
            hit_test: if answered { "covered" } else { "unknown" },
            covered_by,
            scrolled,
        })
    }

    /// Whether `point` is still on `element`, in the window that `scene` was read from. The window and the
    /// tree are read again, for this comes right before the click.
    pub async fn is_still_at(&self, scene: &Scene, element: &Element, wm: &WmState, (x, y): (f64, f64)) -> Result<(), String> {
        let conn = self.connection().await?;
        let win = window_in_sight(wm, &scene.window_id)?;
        let frame = proven_frame(&conn, scene, win, wm).await?;
        let (outer, inner, states) =
            tokio::join!(extents(&conn, frame), extents(&conn, &element.obj), read_states(&conn, &element.obj));
        let mapping = outer.and_then(|outer| WindowMapping::derive(win, outer)).ok_or(MOVED)?;
        let there = states.is_some_and(|states| states >> STATE_DEFUNCT & 1 == 0)
            && inner.is_some_and(|inner| mapping.to_global(inner, element.unit()).contains(x, y));
        if there { Ok(()) } else { Err(MOVED.into()) }
    }

    /// Whether the tree of `scene` is that of its window without a doubt, and that window is in front.
    pub async fn is_proven(&self, scene: &Scene, wm: &WmState) -> Result<(), String> {
        let conn = self.connection().await?;
        proven_frame(&conn, scene, window_in_sight(wm, &scene.window_id)?, wm).await.map(|_| ())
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

    /// Moves the keyboard focus to an element without clicking.
    pub async fn focus(&self, element: &Element, brake: &Brake) -> bool {
        let Ok(conn) = self.connection().await else { return false };
        let Ok(()) = brake.check() else { return false };
        let reply = call(&conn, &element.obj, COMPONENT, "GrabFocus", &()).await;
        reply.is_some_and(|r| r.body().deserialize::<bool>().unwrap_or(false))
    }

    /// What a text field holds right now. `None` when the app does not say, or when the content
    /// is rich (embedded objects) and cannot be compared as plain text.
    pub async fn read_text(&self, element: &Element) -> Option<String> {
        let conn = self.connection().await.ok()?;
        let reply = call(&conn, &element.obj, TEXT, "GetText", &(0i32, -1i32)).await?;
        let text: String = reply.body().deserialize().ok()?;
        (!text.contains('\u{fffc}')).then_some(text)
    }

    /// Waits until the element owns keyboard focus, so text never lands in the wrong field.
    pub async fn wait_focused(&self, element: &Element, timeout: Duration) -> bool {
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

async fn connect() -> Result<zbus::Connection, String> {
    let session = zbus::Connection::session().await.map_err(|e| format!("session bus unavailable: {e}"))?;
    let reply = session
        .call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &())
        .await
        .map_err(|e| format!("org.a11y.Bus unavailable: {e}"))?;
    let addr: String = reply.body().deserialize().map_err(|e| e.to_string())?;
    let bus = zbus::connection::Builder::address(addr.as_str()).map_err(|e| e.to_string())?;
    bus.build().await.map_err(|e| format!("accessibility bus connect failed: {e}"))
}

async fn call<B>(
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
        CALL_TIMEOUT,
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

/// Where the page `obj` is.
async fn address_of(conn: &zbus::Connection, obj: &ObjRef) -> Option<String> {
    // Gecko calls it one way and Chromium another.
    let asked = ["DocURL", "URI"].map(|name| async move {
        let told: String = call(conn, obj, "org.a11y.atspi.Document", "GetAttributeValue", &name).await?.body().deserialize().ok()?;
        (!told.is_empty()).then_some(told)
    });
    join_all(asked).await.into_iter().flatten().next()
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

async fn read_role(conn: &zbus::Connection, obj: &ObjRef) -> Option<u32> {
    call(conn, obj, ACCESSIBLE, "GetRole", &()).await?.body().deserialize().ok()
}

/// The processes in the answers of the bus. One that left since it was listed shows nothing; with
/// any other error the list would be short, so there is none.
fn owners_of(answers: Vec<zbus::fdo::Result<u32>>) -> Option<Vec<u32>> {
    let known = answers.into_iter().filter(|answer| !matches!(answer, Err(zbus::fdo::Error::NameHasNoOwner(_))));
    known.collect::<Result<_, _>>().ok()
}

/// Whether the toplevel `name` of the process `pid` may be one of the windows `hidden`: the two titles
/// change a beat apart, and a browser adds to one of them that the window is incognito.
fn may_be_of(hidden: &[&WmWindow], pid: u32, name: &str) -> bool {
    hidden.iter().filter(|w| crate::peer::same_app(w.pid, pid)).any(|w| {
        let title = w.title.trim();
        name.contains(title) || title.contains(name)
    })
}

pub(crate) const MOVED: &str = "the page or its window moved before the click: look again";
pub(crate) const NOT_PROVEN: &str = "this window cannot be told from another one of its app, so nothing was clicked by its list";

/// The window `id`, which has to be in front and in sight for a click.
fn window_in_sight<'a>(wm: &'a WmState, id: &str) -> Result<&'a WmWindow, String> {
    let win = wm.windows.iter().find(|w| w.id == id).ok_or("the target window was closed")?;
    let workspace = wm.workspaces.iter().find(|ws| ws.id == win.workspace_id);
    let front = wm.focused_window.as_deref().map_or(win.focused, |front| front == id);
    if win.minimized || !front || workspace.is_some_and(|ws| !ws.active) {
        return Err("the target window is not in front any more".into());
    }
    Ok(win)
}

/// The toplevel that `scene` was read from, when it is still that of `win` without a doubt.
async fn proven_frame<'a>(conn: &zbus::Connection, scene: &'a Scene, win: &WmWindow, wm: &WmState) -> Result<&'a ObjRef, String> {
    let frames = frames_of(conn, Some(&[win.pid])).await?;
    let read = scene.frame.as_ref().ok_or("scene has no frame")?;
    if frame_to_click(&frames, win, wm).as_ref() == Some(read) { Ok(read) } else { Err(NOT_PROVEN.into()) }
}

/// [`exact_frame`] for a click, which must never land where another window has something. It is of the very
/// process of `win`, and no window of the app, whichever its process, has the same title.
fn frame_to_click(frames: &[(ObjRef, String, u32)], win: &WmWindow, wm: &WmState) -> Option<ObjRef> {
    let title = win.title.trim();
    let twin = wm.windows.iter().any(|w| w.id != win.id && w.app_id == win.app_id && w.title.trim() == title);
    let frame = exact_frame(frames, win, wm).filter(|_| !twin && win.pid != 0)?;
    frames.iter().any(|(f, _, pid)| *f == frame && *pid == win.pid).then_some(frame)
}

/// The toplevel of `win`, when there is no doubt: the only one of its process with its whole title, and
/// `win` the only one of `wm` like that.
pub(crate) fn exact_frame(frames: &[(ObjRef, String, u32)], win: &WmWindow, wm: &WmState) -> Option<ObjRef> {
    let wanted = win.title.trim();
    let mut named = frames.iter().filter(|(_, name, pid)| name.trim() == wanted && crate::peer::same_app(win.pid, *pid));
    let twins = wm.windows.iter().filter(|w| w.id != win.id && crate::peer::same_app(win.pid, w.pid) && w.title.trim() == wanted).count();
    match (named.next(), named.next()) {
        (Some((frame, ..)), None) if twins == 0 && !wanted.is_empty() => Some(frame.clone()),
        _ => None,
    }
}

/// Finds the toplevel of `win` to read. One that may be of a window of `hidden` is not taken. Titles
/// update a beat apart on each side (`Loading…`), so with none of its title the only close one is, unless it
/// is as close to another window. That is good for reading: a click needs [`frame_to_click`].
fn find_frame(frames: &[(ObjRef, String, u32)], win: &WmWindow, wm: &WmState, hidden: &[&WmWindow]) -> Option<ObjRef> {
    let wanted = win.title.trim();
    let own = |(_, name, pid): &&(ObjRef, String, u32)| crate::peer::same_app(win.pid, *pid) && !may_be_of(hidden, *pid, name);
    let frames: Vec<(ObjRef, String, u32)> = frames.iter().filter(own).cloned().collect();
    if frames.iter().any(|(_, name, _)| name == wanted) {
        return exact_frame(&frames, win, wm);
    }
    let others: Vec<&WmWindow> = wm.windows.iter().filter(|w| w.id != win.id).collect();
    let mut close = frames.iter().filter(|(_, n, pid)| n.len() > 3 && !may_be_of(&others, *pid, n) && (wanted.contains(n.as_str()) || n.contains(wanted)));
    match (close.next(), close.next()) {
        (Some((f, ..)), None) if !wanted.is_empty() => Some(f.clone()),
        _ => None,
    }
}

/// The toplevels of every app, with their names and the process of the app. An app whose process the
/// bus does not tell is left out. With `of`, only those of these processes are asked.
async fn frames_of(conn: &zbus::Connection, of: Option<&[u32]>) -> Result<Vec<(ObjRef, String, u32)>, String> {
    let root = ObjRef { bus: REGISTRY.into(), path: ROOT.into() };
    let apps = children(conn, &root).await;
    if apps.is_empty() {
        return Err("no application is exposing accessibility yet".into());
    }
    Ok(stream::iter(apps)
        .map(|app| async move {
            let Some(pid) = process_of(conn, &app.bus).await else { return Vec::new() };
            if of.is_some_and(|of| !of.iter().any(|one| crate::peer::same_app(*one, pid))) {
                return Vec::new();
            }
            let frames = children(conn, &app).await;
            stream::iter(frames)
                .map(|f| async move {
                    let name = property(conn, &f, "Name").await.unwrap_or_default();
                    (f, name.trim().to_string(), pid)
                })
                .buffered(8)
                .collect::<Vec<_>>()
                .await
        })
        .buffer_unordered(16)
        .flat_map(stream::iter)
        .collect()
        .await)
}

/// The process behind a name of the accessibility bus.
async fn process_of(conn: &zbus::Connection, bus: &str) -> Option<u32> {
    let daemon = ObjRef { bus: "org.freedesktop.DBus".into(), path: "/org/freedesktop/DBus".into() };
    call(conn, &daemon, "org.freedesktop.DBus", "GetConnectionUnixProcessID", &bus).await?.body().deserialize().ok()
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
    const MATCH_ALL: i32 = 1;
    const MATCH_ANY: i32 = 2;
    const SORT_CANONICAL: u32 = 1;
    let mut role_bits = vec![0i32; 5];
    for role in roles {
        role_bits[(role / 32) as usize] |= (1u32 << (role % 32)) as i32;
    }
    let rule: MatchRule = (
        vec![(1u32 << state) as i32, 0],
        MATCH_ALL,
        std::collections::HashMap::new(),
        MATCH_ALL,
        role_bits,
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

/// Finds interactive objects in the window chrome and in every web document on screen.
async fn find_interactive(
    conn: &zbus::Connection,
    frame: &ObjRef,
    outer: (i32, i32, i32, i32),
    page_scale: f64,
) -> Result<(Vec<Found>, Vec<ObjRef>), String> {
    // Inside a page `VISIBLE` also brings what is below the fold (Dive can scroll to it); in the
    // window chrome only `SHOWING` is right, or menus and tabs that are closed would be listed.
    let Some(chrome) = matches(conn, frame, interactive_roles(), STATE_SHOWING).await else {
        return Ok((walk(conn, frame, outer, page_scale).await, Vec::new()));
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
        return Ok((walk(conn, frame, outer, page_scale).await, pages));
    }
    Ok((out, pages))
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

/// Breadth-first fallback for toolkits without `Collection`.
async fn walk(
    conn: &zbus::Connection,
    frame: &ObjRef,
    outer: (i32, i32, i32, i32),
    page_scale: f64,
) -> Vec<Found> {
    let mut level: Vec<Found> = vec![(frame.clone(), None)];
    let mut out = Vec::new();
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
            if role.is_some_and(|r| role_label(r).is_some()) {
                out.push((obj, unit));
            }
            level.extend(kids.into_iter().map(|kid| (kid, unit)));
        }
    }
    out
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

async fn read_element(
    conn: &zbus::Connection,
    obj: ObjRef,
    page: Option<f64>,
    mapping: WindowMapping,
) -> Option<Element> {
    let (role, name, states, area) = tokio::join!(
        read_role(conn, &obj),
        property(conn, &obj, "Name"),
        read_states(conn, &obj),
        extents(conn, &obj),
    );
    let role = role_label(role?)?;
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
        offscreen: states >> STATE_SHOWING & 1 == 0 || !mapping.content.contains(cx, cy),
        rect,
        states,
        obj,
        page,
    })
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
    number(&mut found, rev);
    found
}

fn number(found: &mut [Element], rev: u32) {
    // Ids carry the scene revision, so an id from an older list can never hit a new element. Five
    // digits cost a model as many tokens as four, and do not come back while a scene is remembered.
    let base = (rev % 90 + 10) * 1000;
    for (i, e) in found.iter_mut().enumerate() {
        e.id = base + i as u32;
    }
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
                _ => HitTest::Unknown,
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn only_a_portal_that_left_may_be_missing_from_the_list() {
        use zbus::fdo::Error;
        let gone = || Err(Error::NameHasNoOwner("x".into()));
        assert_eq!(owners_of(vec![Ok(1), gone(), Ok(2)]), Some(vec![1, 2]));
        assert_eq!(owners_of(vec![gone()]), Some(vec![]));
        for error in [Error::UnixProcessIdUnknown("x".into()), Error::AccessDenied("x".into()), Error::NoReply("x".into())] {
            assert_eq!(owners_of(vec![Ok(1), Err(error)]), None);
        }
    }

    #[test]
    fn the_tree_of_one_window_is_never_taken_for_another() {
        let me = std::process::id();
        let frame = |at: &str, name: &str, pid: u32| (ObjRef { bus: ":1.1".into(), path: at.into() }, name.to_string(), pid);
        let win = |id: &str, title: &str| WmWindow { id: id.into(), title: title.into(), pid: me, ..WmWindow::default() };
        let found = |frames: &[(ObjRef, String, u32)], windows: &[WmWindow], hidden: &[&WmWindow]| {
            find_frame(frames, &windows[0], &WmState { windows: windows.to_vec(), ..WmState::default() }, hidden).map(|f| f.path)
        };
        let wiki = win("1", "Ana - Wikipédia");
        // R-SAIDAS A5.3: a private app whose tree has a shorter title than its window
        assert_eq!(found(&[frame("signal", "Ana", me + 1)], &[wiki.clone()], &[]), None, "of another process");
        assert_eq!(found(&[frame("signal", "Ana - Wikipédia", me + 1)], &[wiki.clone()], &[]), None);
        assert_eq!(found(&[frame("wiki", "Ana - Wikipédia", me), frame("signal", "Ana", me + 1)], &[wiki.clone()], &[]), Some("wiki".into()));
        assert_eq!(found(&[frame("wiki", "Ana - Wiki", me)], &[wiki.clone()], &[]), Some("wiki".into()), "its title is a beat late");
        // an incognito window of the same process
        let hidden = win("2", "Ana - Wikipédia");
        assert_eq!(found(&[frame("private", "Ana - Wikipédia (Incognito)", me)], &[wiki.clone(), hidden.clone()], &[&hidden]), None);
        // two that nobody can tell apart
        let both = [frame("a", "Ana - Wikipédia", me), frame("b", "Ana - Wikipédia", me)];
        assert_eq!(found(&both, &[wiki.clone()], &[]), None);
        assert_eq!(found(&both[..1], &[wiki.clone(), hidden], &[]), None);
        assert_eq!(found(&[frame("x", "", me)], &[win("1", "")], &[]), None);
    }

    #[test]
    fn the_side_bar_or_popup_of_a_password_manager_hides_its_window() {
        let config = DiveConfig::default();
        for (name, address, private) in [
            ("Bitwarden", "", true),
            ("Sem nome", "chrome-extension://nngceckbapebfimnlniiiahkandclblb/popup/index.html", true),
            ("Contas.pdf", "chrome-extension://mhjfbmdgcfjbbpaeojofohoefgiehjai/index.html", false),
            ("Loja de webcams", "https://loja.com/", false),
        ] {
            let mut scene = Scene { title: "Loja".into(), addresses: vec![address.into()], documents: vec!["Loja".into(), name.into()], ..Scene::empty(1, None, "") };
            scene.elements = vec![element("Comprar", 0.0, 0.0, false)];
            scene.hide_private(&config);
            assert_eq!((scene.private_tab, scene.elements.is_empty()), (private, private), "{name}");
        }
    }

    #[test]
    fn a_field_for_a_secret_on_the_screen_is_noticed() {
        let shows = |role: &'static str, name: &str, offscreen: bool| {
            let field = Element { role, offscreen, ..element(name, 0.0, 0.0, false) };
            Scene { elements: vec![field], ..Scene::empty(1, None, "") }.asks_for_a_secret()
        };
        assert!(shows("password", "Senha", false) && shows("entry", "Código de verificação", false) && shows("entry", "CVV", false));
        assert!(!shows("password", "Senha", true) && !shows("button", "Enviar código de verificação", false) && !shows("entry", "Buscar", false));
    }

    #[test]
    fn a_private_tab_leaves_nothing_of_its_window() {
        let tab = |name: &str, selected: bool| Element { role: "tab", states: u64::from(selected) << STATE_SELECTED, ..element(name, 0.0, 0.0, false) };
        let config = DiveConfig::default();
        let mut scene = Scene { title: "Loja".into(), ..Scene::empty(1, None, "") };
        scene.elements = vec![tab("Loja", true), tab("Bitwarden: conta do banco", false), element("Comprar", 0.0, 0.0, false)];
        scene.hide_private(&config);
        let names: Vec<_> = scene.elements.iter().map(|e| e.name.as_str()).collect();
        // and the list has no gap where it was
        assert_eq!((names, scene.private_tab), (vec!["Loja", "Comprar"], false));
        let ids: Vec<u32> = scene.elements.iter().map(|e| e.id).collect();
        assert_eq!(ids[1], ids[0] + 1);
        scene.elements.push(tab("Bitwarden", true));
        scene.hide_private(&config);
        assert!(scene.private_tab && scene.elements.is_empty() && scene.title.is_empty());
        assert!(crate::actions::private_tab(&scene, &config), "and it is still known that there is no looking");
    }

    fn window(x: i32, y: i32, width: i32, height: i32) -> WmWindow {
        WmWindow { id: "w".into(), x, y, width, height, ..WmWindow::default() }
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
        }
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
}
