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

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::stream::{self, StreamExt};
use lume_wm::{WmState, WmWindow};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const ACTION: &str = "org.a11y.atspi.Action";
const TEXT: &str = "org.a11y.atspi.Text";
const COLLECTION: &str = "org.a11y.atspi.Collection";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";

/// Coordinates relative to the client's toplevel surface (`ATSPI_COORD_TYPE_WINDOW`).
const COORD_WINDOW: u32 = 1;
const SCROLL_ANYWHERE: u32 = 6;

/// One slow application must never hold a turn hostage.
const CALL_TIMEOUT: Duration = Duration::from_millis(250);
const ACTIONS_TIMEOUT: Duration = Duration::from_millis(300);
const BUILD_TIMEOUT: Duration = Duration::from_millis(1200);
const MAX_MATCHES: i32 = 600;
const MAX_LISTED: usize = 180;
const PARALLEL_CALLS: usize = 48;

// AtspiStateType bits.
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
    /// Derives the mapping from the compositor window and the client's own frame size.
    /// Returns `None` when both disagree, which must never be papered over with a guess.
    pub fn derive(win: &WmWindow, frame_w: f64, frame_h: f64) -> Option<Self> {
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
            origin_x: wx - inset,
            origin_y: wy + titlebar - inset,
            inset,
            titlebar,
            content: Rect { x: wx, y: wy + titlebar, w: ww, h: wh - titlebar },
        })
    }

    fn to_global(self, (x, y, w, h): (i32, i32, i32, i32)) -> Rect {
        Rect {
            x: self.origin_x + f64::from(x),
            y: self.origin_y + f64::from(y),
            w: f64::from(w),
            h: f64::from(h),
        }
    }

    fn to_surface(self, x: f64, y: f64) -> (i32, i32) {
        ((x - self.origin_x).round() as i32, (y - self.origin_y).round() as i32)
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
}

impl Element {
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
    pub build_ms: u64,
    #[serde(skip)]
    frame: Option<ObjRef>,
}

impl Scene {
    fn empty(rev: u32, win: Option<&WmWindow>, note: impl Into<String>) -> Self {
        Self {
            rev,
            window_id: win.map(|w| w.id.clone()).unwrap_or_default(),
            app_id: win.map(|w| w.app_id.clone()).unwrap_or_default(),
            title: win.map(|w| w.title.clone()).unwrap_or_default(),
            mapping: None,
            elements: Vec::new(),
            note: Some(note.into()),
            build_ms: 0,
            frame: None,
        }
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

    /// What an action changed, in words the model can act on.
    pub fn change_since(&self, before: &Scene) -> String {
        if self.window_id != before.window_id {
            format!("another window is active now: {:?}", self.title)
        } else if self.title != before.title {
            format!("the page changed from {:?} to {:?}", before.title, self.title)
        } else if self.signature() != before.signature() {
            "the elements on screen changed".into()
        } else if self.elements.is_empty() {
            "unknown: this app does not describe its screen".into()
        } else {
            "nothing visible changed yet".into()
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

    /// Smallest element under a global point, used to snap visual guesses onto real widgets.
    pub fn element_at(&self, x: f64, y: f64) -> Option<&Element> {
        self.elements
            .iter()
            .filter(|e| !e.offscreen && e.rect.contains(x, y))
            .min_by(|a, b| (a.rect.w * a.rect.h).total_cmp(&(b.rect.w * b.rect.h)))
    }

    /// Compact text for the model: `id role "name" @x%,y% flags`, in reading order.
    pub fn to_prompt(&self) -> String {
        let mut out = format!("JANELA ATIVA: {} — {:?}\n", self.app_id, self.title);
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
            out.push_str(&format!("{} {} {:?} @{px:.0},{py:.0}", e.id, e.role, e.name));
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

    async fn connection(&self) -> Result<zbus::Connection, String> {
        let mut st = self.inner.lock().await;
        if let Some(conn) = &st.conn {
            return Ok(conn.clone());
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
            Some(win) => match tokio::time::timeout(BUILD_TIMEOUT, self.build_for(rev, win)).await {
                Ok(Ok(scene)) => scene,
                Ok(Err(note)) => Scene::empty(rev, Some(win), note),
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
        if st.recent.len() > 4 {
            st.recent.remove(0);
        }
        scene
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

    async fn build_for(&self, rev: u32, win: &WmWindow) -> Result<Scene, String> {
        let conn = self.connection().await?;
        let frame = find_frame(&conn, win)
            .await?
            .ok_or_else(|| format!("'{}' exposes no accessibility tree", win.app_id))?;
        let (_, _, fw, fh) = extents(&conn, &frame)
            .await
            .ok_or_else(|| "frame has no extents".to_string())?;
        let mapping = WindowMapping::derive(win, f64::from(fw), f64::from(fh)).ok_or_else(|| {
            format!(
                "geometry mismatch: client frame {fw}x{fh}, compositor window {}x{}",
                win.width, win.height
            )
        })?;

        let refs = find_interactive(&conn, &frame).await?;
        let found: Vec<Element> = stream::iter(refs)
            .map(|obj| read_element(&conn, obj, mapping))
            .buffered(PARALLEL_CALLS)
            .filter_map(|e| async move { e })
            .collect()
            .await;
        let elements = arrange(found, rev);
        let note = elements.is_empty().then(|| "tree has no interactive elements".to_string());
        Ok(Scene {
            rev,
            window_id: win.id.clone(),
            app_id: win.app_id.clone(),
            title: win.title.clone(),
            mapping: Some(mapping),
            elements,
            note,
            build_ms: 0,
            frame: Some(frame),
        })
    }

    /// Re-reads an element right before clicking: the page may have moved since the scene was
    /// built. Scrolls it into view when needed and picks a point that really belongs to it.
    pub async fn resolve_live(
        &self,
        scene: &Scene,
        element: &Element,
        wm: &WmState,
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
        let (_, _, fw, fh) = extents(&conn, frame).await.ok_or("frame has no extents")?;
        let mapping = WindowMapping::derive(win, f64::from(fw), f64::from(fh))
            .ok_or("window geometry changed, rebuild the scene")?;

        let read_rect = || async {
            extents(&conn, &element.obj)
                .await
                .filter(|(_, _, w, h)| *w > 0 && *h > 0)
                .map(|r| mapping.to_global(r))
        };
        let mut rect = read_rect().await.ok_or("element has no on-screen area")?;
        let mut scrolled = false;
        let (cx, cy) = rect.center();
        if !mapping.content.contains(cx, cy) || states >> STATE_SHOWING & 1 == 0 {
            let _ = call(&conn, &element.obj, COMPONENT, "ScrollTo", &(SCROLL_ANYWHERE,)).await;
            scrolled = true;
            // Wait for smooth scrolling to settle: two identical consecutive reads.
            for _ in 0..12 {
                tokio::time::sleep(Duration::from_millis(40)).await;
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
            let (sx, sy) = mapping.to_surface(point.0, point.1);
            match hit_test(&conn, frame, &element.obj, sx, sy).await {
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

    /// Asks the app itself to press the element, without any pointer. Used when the compositor
    /// cannot inject input: `uinput` lands on whichever monitor holds the user's mouse, while
    /// this always reaches the right widget. Returns the action that ran.
    pub async fn activate(&self, element: &Element) -> Result<&'static str, String> {
        let conn = self.connection().await?;
        let accepted = |reply: Option<zbus::Message>| {
            reply.and_then(|r| r.body().deserialize::<bool>().ok()).unwrap_or(false)
        };
        if element.is_editable() {
            let reply = call(&conn, &element.obj, COMPONENT, "GrabFocus", &()).await;
            return if accepted(reply) { Ok("focus") } else { Err("app refused focus".into()) };
        }
        // Firefox loads its actions only once someone asks for them, and until then it accepts
        // `DoAction` and silently drops it, so wait until it admits having one.
        let deadline = Instant::now() + ACTIONS_TIMEOUT;
        while action_count(&conn, &element.obj).await == 0 {
            if Instant::now() >= deadline {
                return Err("app has no press action".into());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let reply = call(&conn, &element.obj, ACTION, "DoAction", &(0i32,)).await;
        if accepted(reply) { Ok("press") } else { Err("app has no press action".into()) }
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

async fn action_count(conn: &zbus::Connection, obj: &ObjRef) -> i32 {
    let reply = call(conn, obj, "org.freedesktop.DBus.Properties", "Get", &(ACTION, "NActions")).await;
    reply
        .and_then(|r| r.body().deserialize::<OwnedValue>().ok())
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(0)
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

/// Finds the toplevel whose title is the compositor's window title.
async fn find_frame(conn: &zbus::Connection, win: &WmWindow) -> Result<Option<ObjRef>, String> {
    let root = ObjRef { bus: REGISTRY.into(), path: ROOT.into() };
    let apps = children(conn, &root).await;
    if apps.is_empty() {
        return Err("no application is exposing accessibility yet".into());
    }
    let wanted = win.title.trim().to_string();
    let frames: Vec<(ObjRef, String)> = stream::iter(apps)
        .map(|app| async move {
            let frames = children(conn, &app).await;
            stream::iter(frames)
                .map(|f| async move {
                    let name = property(conn, &f, "Name").await.unwrap_or_default();
                    (f, name.trim().to_string())
                })
                .buffered(8)
                .collect::<Vec<_>>()
                .await
        })
        .buffer_unordered(16)
        .flat_map(stream::iter)
        .collect()
        .await;
    if let Some((f, _)) = frames.iter().find(|(_, n)| !n.is_empty() && *n == wanted) {
        return Ok(Some(f.clone()));
    }
    // Titles update a beat apart on each side (`Loading…`), so accept a single containment match.
    let mut close = frames
        .iter()
        .filter(|(_, n)| n.len() > 3 && (wanted.contains(n.as_str()) || n.contains(&wanted)));
    Ok(match (close.next(), close.next()) {
        (Some((f, _)), None) if !wanted.is_empty() => Some(f.clone()),
        _ => None,
    })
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

/// Finds interactive objects in the window chrome and in every web document on screen.
async fn find_interactive(conn: &zbus::Connection, frame: &ObjRef) -> Result<Vec<ObjRef>, String> {
    let interactive = || INTERACTIVE_ROLES.iter().map(|(role, _)| *role);
    // Inside a page `VISIBLE` also brings what is below the fold (Dive can scroll to it); in the
    // window chrome only `SHOWING` is right, or menus and tabs that are closed would be listed.
    let Some(mut out) = matches(conn, frame, interactive(), STATE_SHOWING).await else {
        return Ok(walk(conn, frame).await);
    };
    // Searches stop at document borders, so each page and iframe is asked separately.
    let mut pending = vec![frame.clone()];
    let mut seen: HashSet<ObjRef> = pending.iter().cloned().collect();
    for _ in 0..4 {
        let found: Vec<ObjRef> = stream::iter(pending)
            .map(|root| async move {
                matches(conn, &root, DOCUMENT_ROLES.iter().copied(), STATE_SHOWING)
                    .await
                    .unwrap_or_default()
            })
            .buffered(8)
            .flat_map(stream::iter)
            .collect()
            .await;
        pending = found.into_iter().filter(|doc| seen.insert(doc.clone())).take(24).collect();
        if pending.is_empty() {
            break;
        }
        let inside: Vec<Vec<ObjRef>> = stream::iter(pending.clone())
            .map(|doc| async move {
                matches(conn, &doc, interactive(), STATE_VISIBLE).await.unwrap_or_default()
            })
            .buffered(8)
            .collect()
            .await;
        out.extend(inside.into_iter().flatten());
    }
    let mut unique = HashSet::new();
    out.retain(|obj| unique.insert(obj.clone()));
    if out.is_empty() {
        return Ok(walk(conn, frame).await);
    }
    Ok(out)
}

/// Breadth-first fallback for toolkits without `Collection`.
async fn walk(conn: &zbus::Connection, frame: &ObjRef) -> Vec<ObjRef> {
    let mut level = vec![frame.clone()];
    let mut out = Vec::new();
    let mut visited = 0usize;
    for _ in 0..40 {
        if level.is_empty() || visited > 4000 || out.len() >= MAX_MATCHES as usize {
            break;
        }
        visited += level.len();
        let batch: Vec<(ObjRef, Option<u32>, Vec<ObjRef>)> = stream::iter(level)
            .map(|obj| async move {
                let (role, kids) = tokio::join!(read_role(conn, &obj), children(conn, &obj));
                (obj, role, kids)
            })
            .buffered(PARALLEL_CALLS)
            .collect()
            .await;
        level = Vec::new();
        for (obj, role, kids) in batch {
            if role.is_some_and(|r| role_label(r).is_some()) {
                out.push(obj);
            }
            level.extend(kids);
        }
    }
    out
}

async fn read_element(
    conn: &zbus::Connection,
    obj: ObjRef,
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
    let rect = mapping.to_global(area);
    let (cx, cy) = rect.center();
    Some(Element {
        id: 0,
        role: if role == "text" { "entry" } else { role },
        name: name.chars().take(90).collect(),
        offscreen: states >> STATE_SHOWING & 1 == 0 || !mapping.content.contains(cx, cy),
        rect,
        states,
        obj,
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
    // Ids carry the scene revision, so an id from an older list can never hit a new element.
    let base = (rev % 9 + 1) * 1000;
    for (i, e) in found.iter_mut().enumerate() {
        e.id = base + i as u32;
    }
    found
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
    target: &ObjRef,
    x: i32,
    y: i32,
) -> HitTest {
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
            if !hosts(conn, &found, &obj).await {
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
async fn hosts(conn: &zbus::Connection, found: &ObjRef, document: &ObjRef) -> bool {
    let (role, outer, inner) =
        tokio::join!(read_role(conn, found), extents(conn, found), extents(conn, document));
    role.is_some_and(|r| CONTAINER_ROLES.contains(&r))
        && outer.zip(inner).is_some_and(|((ox, oy, ow, oh), (x, y, w, h))| {
            ox <= x && oy <= y && ox + ow >= x + w && oy + oh >= y + h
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(x: i32, y: i32, width: i32, height: i32) -> WmWindow {
        WmWindow { id: "w".into(), x, y, width, height, ..WmWindow::default() }
    }

    fn element(name: &str, x: f64, y: f64, offscreen: bool) -> Element {
        Element {
            id: 0,
            role: "button",
            name: name.into(),
            rect: Rect { x, y, w: 40.0, h: 20.0 },
            offscreen,
            states: 0,
            obj: ObjRef { bus: ":1.1".into(), path: format!("/{name}/{x}") },
        }
    }

    /// Values measured on `lume-comp`: Chrome draws a 10 px shadow and gets a 32 px titlebar.
    #[test]
    fn maps_chrome_surface_to_global() {
        let m = WindowMapping::derive(&window(214, 100, 852, 532), 872.0, 520.0).unwrap();
        assert_eq!((m.inset, m.titlebar), (10.0, 32.0));
        assert_eq!(m.to_global((110, 147, 120, 40)).center(), (374.0, 289.0));
        assert_eq!(m.to_surface(374.0, 289.0), (170, 167));
    }

    #[test]
    fn maps_firefox_surface_to_global() {
        let m = WindowMapping::derive(&window(0, 0, 1280, 800), 1280.0, 768.0).unwrap();
        assert_eq!((m.inset, m.titlebar), (0.0, 32.0));
        assert_eq!(m.to_global((300, 285, 400, 36)).center(), (500.0, 335.0));
    }

    #[test]
    fn refuses_to_guess_when_geometry_disagrees() {
        assert!(WindowMapping::derive(&window(0, 0, 1280, 800), 640.0, 480.0).is_none());
        assert!(WindowMapping::derive(&window(0, 0, 0, 0), 640.0, 480.0).is_none());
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
