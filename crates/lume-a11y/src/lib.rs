// SPDX-License-Identifier: GPL-3.0-only

//! Shared AT-SPI accessibility grounding and Wayland global-coordinate mapping for LumeOS.
//!
//! Wayland clients do not know their global desktop position, so AT-SPI extents are reported
//! relative to each client's own toplevel surface. [`WindowMapping`] reconciles client extents
//! with `lume-comp`'s [`WmWindow`] rectangle (subtracting client shadow insets and adding
//! server-side titlebar height) to yield accurate global logical coordinates.
//!
//! Designed for both progressive multi-window streaming (`lume-hints`) and single-window
//! grounding (`lume-dived`), with strict per-call and per-window timeouts so a slow or hung
//! application never stalls the caller.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use futures_util::stream::{self, StreamExt};
use lume_wm::{WmState, WmWindow};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, mpsc};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const COLLECTION: &str = "org.a11y.atspi.Collection";
const TEXT: &str = "org.a11y.atspi.Text";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";

/// Coordinates relative to the client's toplevel surface (`ATSPI_COORD_TYPE_WINDOW`).
const COORD_WINDOW: u32 = 1;

const CALL_TIMEOUT: Duration = Duration::from_millis(220);
const WINDOW_TIMEOUT: Duration = Duration::from_millis(1200);
const MAX_MATCHES: i32 = 600;
const PARALLEL_CALLS: usize = 48;

// AtspiStateType bits.
pub const STATE_ACTIVE: u32 = 1;
pub const STATE_CHECKED: u32 = 4;
pub const STATE_DEFUNCT: u32 = 6;
pub const STATE_EDITABLE: u32 = 7;
pub const STATE_EXPANDED: u32 = 10;
pub const STATE_FOCUSED: u32 = 12;
pub const STATE_SELECTED: u32 = 23;
pub const STATE_SHOWING: u32 = 25;
pub const STATE_VISIBLE: u32 = 30;

const ROLE_PASSWORD: u32 = 40;
/// `DOCUMENT_FRAME`, `DOCUMENT_TEXT`, `DOCUMENT_WEB`, `DOCUMENT_EMAIL`.
const DOCUMENT_ROLES: &[u32] = &[82, 94, 95, 96];

/// `(AtspiRole, short semantic label)`.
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

pub fn role_label(role: u32) -> Option<&'static str> {
    INTERACTIVE_ROLES
        .iter()
        .find(|(r, _)| *r == role)
        .map(|(_, l)| *l)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    pub fn area(&self) -> f64 {
        (self.w.max(0.0)) * (self.h.max(0.0))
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
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowMapping {
    /// Global position of the client surface's `(0, 0)`.
    pub origin_x: f64,
    pub origin_y: f64,
    /// Invisible shadow border the client draws around its window (e.g. Chrome: 10 px).
    pub inset: f64,
    /// Server-side titlebar `lume-comp` counts as part of the window (32 px, 0 without SSD).
    pub titlebar: f64,
    /// Visible client content area in global coordinates.
    pub content: Rect,
}

impl WindowMapping {
    /// Derives the mapping from the compositor window and the client's frame `(x, y, w, h)`.
    /// Returns `None` when both disagree beyond expected shadow/titlebar bounds.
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
            content: Rect {
                x: wx,
                y: wy + titlebar,
                w: ww,
                h: (wh - titlebar).max(0.0),
            },
        })
    }

    pub fn to_global(self, (x, y, w, h): (i32, i32, i32, i32), unit: f64) -> Rect {
        Rect {
            x: self.origin_x + f64::from(x) / unit,
            y: self.origin_y + f64::from(y) / unit,
            w: f64::from(w) / unit,
            h: f64::from(h) / unit,
        }
    }

    pub fn to_surface(self, (x, y): (f64, f64), hit_scale: f64) -> (i32, i32) {
        (
            ((x - self.origin_x) * hit_scale).round() as i32,
            ((y - self.origin_y) * hit_scale).round() as i32,
        )
    }
}

/// Stable D-Bus address of an accessible object.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObjRef {
    pub bus: String,
    pub path: String,
}

/// Enumerated top-level AT-SPI frame metadata used to match compositor windows accurately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameInfo {
    pub obj: ObjRef,
    pub name: String,
    pub pid: Option<u32>,
    pub active: bool,
    pub extents: Option<(i32, i32, i32, i32)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct A11yElement {
    pub role: &'static str,
    pub name: String,
    pub rect: Rect,
    pub window_id: String,
    pub app_id: String,
    pub output: String,
    pub focused_window: bool,
    pub editable: bool,
    pub offscreen: bool,
    pub states: u64,
    #[serde(skip)]
    pub obj: ObjRef,
}

#[derive(Debug, Clone, Serialize)]
pub struct WindowSnapshot {
    pub window_id: String,
    pub app_id: String,
    pub title: String,
    pub output: String,
    pub focused: bool,
    pub mapping: Option<WindowMapping>,
    pub elements: Vec<A11yElement>,
    pub note: Option<String>,
    pub build_ms: u64,
    /// Time spent looking for card media hidden from assistive tech ([`media_slots`]).
    pub media_ms: f64,
    /// Media targets added by [`media_slots`] (before deduplication).
    pub media_count: usize,
    /// [`media_slots`] ran out of time or calls and kept only what it had found.
    pub media_gave_up: bool,
}

/// Long-lived AT-SPI client shared across progressive queries.
#[derive(Clone, Default)]
pub struct A11yClient {
    conn: Arc<Mutex<Option<zbus::Connection>>>,
}

impl A11yClient {
    /// Reads session `org.a11y.Status.IsEnabled`.
    pub async fn is_session_accessibility_enabled() -> Result<bool, String> {
        let session = zbus::Connection::session().await.map_err(|e| e.to_string())?;
        let reply = session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.a11y.Status", "IsEnabled"),
            )
            .await
            .map_err(|e| e.to_string())?;
        let val: OwnedValue = reply.body().deserialize().map_err(|e| e.to_string())?;
        bool::try_from(val).map_err(|e| e.to_string())
    }

    /// Sets session `org.a11y.Status.IsEnabled`. `at-spi-bus-launcher` writes it into the settings of the desktop as
    /// well (`org.gnome.desktop.interface toolkit-accessibility`), so it outlives the session, and `false` takes that
    /// setting from whoever else relies on it.
    pub async fn set_session_accessibility(enabled: bool) -> Result<(), String> {
        let session = zbus::Connection::session().await.map_err(|e| e.to_string())?;
        session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.freedesktop.DBus.Properties"),
                "Set",
                &(
                    "org.a11y.Status",
                    "IsEnabled",
                    zbus::zvariant::Value::from(enabled),
                ),
            )
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    async fn connection(&self) -> Result<zbus::Connection, String> {
        let mut guard = self.conn.lock().await;
        if let Some(conn) = guard.as_ref() {
            return Ok(conn.clone());
        }
        let session = zbus::Connection::session()
            .await
            .map_err(|e| format!("session bus unavailable: {e}"))?;
        let reply = session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.a11y.Bus"),
                "GetAddress",
                &(),
            )
            .await
            .map_err(|e| format!("org.a11y.Bus unavailable: {e}"))?;
        let addr: String = reply.body().deserialize().map_err(|e| e.to_string())?;
        let conn = zbus::connection::Builder::address(addr.as_str())
            .map_err(|e| e.to_string())?
            .build()
            .await
            .map_err(|e| format!("accessibility bus connect failed: {e}"))?;
        *guard = Some(conn.clone());
        Ok(conn)
    }

    /// Streams interactive elements for all visible windows on the active workspace
    /// (optionally filtered to `output_filter`). The focused window is queried first
    /// so its hints appear immediately, followed by remaining visible windows concurrently.
    pub async fn stream_visible_windows(
        &self,
        wm: &WmState,
        output_filter: Option<&str>,
        include_offscreen: bool,
        tx: mpsc::UnboundedSender<WindowSnapshot>,
    ) {
        self.stream_visible_windows_with_pids(
            wm,
            &HashMap::new(),
            output_filter,
            include_offscreen,
            tx,
        )
        .await;
    }

    /// Streams interactive elements using compositor-supplied per-window PIDs so windows
    /// sharing identical titles (e.g. two terminals titled `~`) match their own AT-SPI frames.
    pub async fn stream_visible_windows_with_pids(
        &self,
        wm: &WmState,
        window_pids: &HashMap<String, u32>,
        output_filter: Option<&str>,
        include_offscreen: bool,
        tx: mpsc::UnboundedSender<WindowSnapshot>,
    ) {
        let windows = visible_windows_for_query(wm, output_filter);
        if windows.is_empty() {
            return;
        }

        let conn = match self.connection().await {
            Ok(c) => c,
            Err(err) => {
                if let Some(first) = windows.first() {
                    let _ = tx.send(WindowSnapshot {
                        window_id: first.id.clone(),
                        app_id: first.app_id.clone(),
                        title: first.title.clone(),
                        output: first.output.clone(),
                        focused: first.focused,
                        mapping: None,
                        elements: Vec::new(),
                        note: Some(err),
                        build_ms: 0,
                        media_ms: 0.0,
                        media_count: 0,
                        media_gave_up: false,
                    });
                }
                return;
            }
        };

        let frames = match list_all_frames(&conn).await {
            Ok(f) => f,
            Err(err) => {
                if let Some(first) = windows.first() {
                    let _ = tx.send(WindowSnapshot {
                        window_id: first.id.clone(),
                        app_id: first.app_id.clone(),
                        title: first.title.clone(),
                        output: first.output.clone(),
                        focused: first.focused,
                        mapping: None,
                        elements: Vec::new(),
                        note: Some(err),
                        build_ms: 0,
                        media_ms: 0.0,
                        media_count: 0,
                        media_gave_up: false,
                    });
                }
                return;
            }
        };

        // Deterministically assign each compositor window a unique AT-SPI frame upfront
        // (focused window first) using PID + geometry + active state + title.
        let mut used_frames = HashSet::new();
        let mut paired: Vec<(WmWindow, Option<FrameInfo>, f64)> = Vec::with_capacity(windows.len());
        for win in windows {
            let win_pid = window_pids.get(&win.id).copied();
            let matched = match_frame_for_window(&frames, &win, win_pid, &used_frames);
            if let Some(ref f) = matched {
                used_frames.insert(f.obj.clone());
            }
            let scale = output_scale(wm, &win);
            paired.push((win, matched, scale));
        }

        let mut iter = paired.into_iter();
        if let Some((first_win, first_frame, scale)) = iter.next() {
            let snap = query_window_with_frame(
                &conn,
                first_frame,
                &first_win,
                scale,
                include_offscreen,
            )
            .await;
            if tx.send(snap).is_err() {
                return;
            }
        }

        let rest: Vec<(WmWindow, Option<FrameInfo>, f64)> = iter.collect();
        if rest.is_empty() {
            return;
        }

        let futs = rest.into_iter().map(|(win, frame, scale)| {
            let conn = conn.clone();
            let tx = tx.clone();
            async move {
                let snap =
                    query_window_with_frame(&conn, frame, &win, scale, include_offscreen).await;
                let _ = tx.send(snap);
            }
        });
        join_all(futs).await;
    }
}

/// Selects visible non-minimized windows on active workspaces, ordered with the
/// focused window first.
pub fn visible_windows_for_query(wm: &WmState, output_filter: Option<&str>) -> Vec<WmWindow> {
    let active_ws_by_output: HashMap<&str, i32> = wm
        .outputs
        .iter()
        .map(|o| (o.name.as_str(), o.active_workspace))
        .collect();

    let mut wins: Vec<WmWindow> = wm
        .windows
        .iter()
        .filter(|w| {
            if w.minimized || w.width < 10 || w.height < 10 {
                return false;
            }
            if let Some(out) = output_filter
                && w.output != out
            {
                return false;
            }
            active_ws_by_output
                .get(w.output.as_str())
                .is_none_or(|&ws| ws == w.workspace_id)
        })
        .cloned()
        .collect();

    let focused_id = wm.focused_window.as_deref();
    wins.sort_by_key(|w| {
        let is_focused = w.focused || focused_id.is_some_and(|fid| fid == w.id);
        (!is_focused, w.y, w.x)
    });
    wins
}

fn output_scale(wm: &WmState, win: &WmWindow) -> f64 {
    let scale = wm
        .outputs
        .iter()
        .find(|o| o.name == win.output)
        .map_or(1.0, |o| o.scale);
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

async fn query_window_with_frame(
    conn: &zbus::Connection,
    frame: Option<FrameInfo>,
    win: &WmWindow,
    scale: f64,
    include_offscreen: bool,
) -> WindowSnapshot {
    let started = Instant::now();
    let res = tokio::time::timeout(
        WINDOW_TIMEOUT,
        build_window_snapshot(conn, frame, win, scale, include_offscreen),
    )
    .await;
    let mut snap = match res {
        Ok(Ok(s)) => s,
        Ok(Err(note)) => WindowSnapshot {
            window_id: win.id.clone(),
            app_id: win.app_id.clone(),
            title: win.title.clone(),
            output: win.output.clone(),
            focused: win.focused,
            mapping: None,
            elements: Vec::new(),
            note: Some(note),
            build_ms: 0,
            media_ms: 0.0,
            media_count: 0,
            media_gave_up: false,
        },
        Err(_) => WindowSnapshot {
            window_id: win.id.clone(),
            app_id: win.app_id.clone(),
            title: win.title.clone(),
            output: win.output.clone(),
            focused: win.focused,
            mapping: None,
            elements: Vec::new(),
            note: Some("accessibility query timed out".into()),
            build_ms: 0,
            media_ms: 0.0,
            media_count: 0,
            media_gave_up: false,
        },
    };
    snap.build_ms = started.elapsed().as_millis() as u64;
    snap
}

async fn build_window_snapshot(
    conn: &zbus::Connection,
    frame_info: Option<FrameInfo>,
    win: &WmWindow,
    scale: f64,
    include_offscreen: bool,
) -> Result<WindowSnapshot, String> {
    let Some(frame_info) = frame_info else {
        return Err("window has no matching AT-SPI frame".into());
    };
    let started = Instant::now();
    let frame = frame_info.obj;
    let outer = match frame_info.extents {
        Some(ext) => ext,
        None => extents(conn, &frame)
            .await
            .ok_or_else(|| "AT-SPI frame returned no extents".to_string())?,
    };
    let Some(mapping) = WindowMapping::derive(win, outer) else {
        return Err("AT-SPI frame geometry disagreed with compositor window".into());
    };

    let tk = toolkit(conn, &frame).await;
    let page_scale = if tk.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("Chromium")) {
        scale
    } else {
        1.0
    };

    let (found, pages) = find_interactive(conn, &frame, outer, page_scale).await;
    let read: Vec<(A11yElement, Option<f64>)> = stream::iter(found)
        .map(|(obj, page)| async move {
            read_element(conn, obj, page, mapping, win)
                .await
                .map(|el| (el, page))
        })
        .buffer_unordered(PARALLEL_CALLS)
        .filter_map(|opt| async move { opt })
        .collect()
        .await;

    // The media search gets what is left of the window's time, never more than its own budget:
    // when it runs out it gives up and the normal targets go out as they are.
    let media_started = Instant::now();
    let left = WINDOW_TIMEOUT.saturating_sub(started.elapsed() + MEDIA_RESERVE);
    let budget = left.min(media_budget());
    let (media, media_gave_up) = if !media_slots_enabled() || budget.is_zero() {
        (Vec::new(), !budget.is_zero() && media_slots_enabled())
    } else {
        match tokio::time::timeout(budget, media_slots(conn, &read, mapping, win, &pages)).await {
            Ok((media, complete)) => (media, !complete),
            Err(_) => (Vec::new(), true),
        }
    };
    let media_ms = media_started.elapsed().as_secs_f64() * 1000.0;
    let media_count = media.len();
    let raw: Vec<A11yElement> = read.into_iter().map(|(el, _)| el).chain(media).collect();

    let elements = filter_and_dedup_elements(raw, mapping.content, include_offscreen);
    Ok(WindowSnapshot {
        window_id: win.id.clone(),
        app_id: win.app_id.clone(),
        title: win.title.clone(),
        output: win.output.clone(),
        focused: win.focused,
        mapping: Some(mapping),
        elements,
        note: None,
        build_ms: 0,
        media_ms,
        media_count,
        media_gave_up,
    })
}

/// Filters offscreen/oversized elements, orders in reading order, and deduplicates
/// near-identical centers (e.g. a button wrapping an inner link).
pub fn filter_and_dedup_elements(
    mut found: Vec<A11yElement>,
    viewport: Rect,
    include_offscreen: bool,
) -> Vec<A11yElement> {
    let max_area = viewport.area() * 0.85;
    found.retain(|e| {
        if !include_offscreen && e.offscreen {
            return false;
        }
        if e.rect.w < 6.0 || e.rect.h < 6.0 {
            return false;
        }
        if max_area > 0.0 && e.rect.area() > max_area {
            return false;
        }
        true
    });

    found.sort_by(|a, b| {
        (a.offscreen, (a.rect.y / 14.0) as i64, a.rect.x as i64).cmp(&(
            b.offscreen,
            (b.rect.y / 14.0) as i64,
            b.rect.x as i64,
        ))
    });

    let mut kept: Vec<A11yElement> = Vec::with_capacity(found.len());
    for elem in found {
        let (cx, cy) = elem.rect.center();
        let duplicate = kept.iter().any(|prev| {
            let (px, py) = prev.rect.center();
            (cx - px).abs() < 10.0 && (cy - py).abs() < 10.0
        });
        if !duplicate {
            kept.push(elem);
        }
    }
    kept
}

/// Empty boxes that can stand for card media whose own link is hidden from assistive tech:
/// `FILLER`, `PANEL`, `UNKNOWN`, `SECTION` (Chromium's `generic`) and `VIDEO`.
const MEDIA_BOX_ROLES: &[u32] = &[20, 39, 67, 85, 107];
const MEDIA_MIN_W: f64 = 64.0;
const MEDIA_MIN_H: f64 = 36.0;
/// Only text-like links (a title, a channel name) start the search.
const MEDIA_LINK_MAX_H: f64 = 96.0;
const MEDIA_MAX_LINKS: usize = 48;
const MEDIA_CLIMB: usize = 6;
/// An empty part of a card must look like media: no strip of padding, no column of text.
const REGION_MIN_W: f64 = 96.0;
const REGION_MIN_H: f64 = 68.0;
const REGION_ASPECT: std::ops::RangeInclusive<f64> = 0.4..=3.0;
/// A container with more children than this is a list or a page region, not a card.
const MEDIA_MAX_CHILDREN: usize = 24;
/// A container covering more of the window than this is a page region, not a card.
const MEDIA_MAX_CARD_FRACTION: f64 = 0.5;
/// A card holds a few links (title, channel, avatar); a menu, a list or a nav holds many.
const MEDIA_CARD_MAX_LINKS: usize = 8;
/// The card's title: a link with a real name right under or beside the media.
const MEDIA_TITLE_GAP: f64 = 40.0;
const MEDIA_TITLE_MIN_CHARS: usize = 8;
/// Time and D-Bus calls the search may spend per window; past either it gives up and keeps
/// what it has, and the window's normal targets are never held back by it.
const MEDIA_BUDGET: Duration = Duration::from_millis(80);
const MEDIA_RESERVE: Duration = Duration::from_millis(150);
const MEDIA_MAX_CALLS: usize = 800;
const MEDIA_PARALLEL: usize = 16;

/// `LUME_HINTS_MEDIA_TRACE=1` prints why each opened card gave no media (stderr).
fn media_trace(what: &str, card: &Rect) {
    if std::env::var_os("LUME_HINTS_MEDIA_TRACE").is_some() {
        eprintln!("media: {what} card=({:.0},{:.0} {:.0}x{:.0})", card.x, card.y, card.w, card.h);
    }
}

/// `LUME_HINTS_MEDIA_BUDGET_MS` and `LUME_HINTS_MEDIA_MAX_CALLS` lower the budget to see the
/// search give up (measurements); they never raise it.
fn media_budget() -> Duration {
    env_cap("LUME_HINTS_MEDIA_BUDGET_MS", MEDIA_BUDGET.as_millis() as usize)
        .map_or(MEDIA_BUDGET, |ms| Duration::from_millis(ms as u64))
}

fn media_max_calls() -> usize {
    env_cap("LUME_HINTS_MEDIA_MAX_CALLS", MEDIA_MAX_CALLS).unwrap_or(MEDIA_MAX_CALLS)
}

fn env_cap(name: &str, max: usize) -> Option<usize> {
    let v: usize = std::env::var(name).ok()?.parse().ok()?;
    Some(v.min(max))
}

/// `LUME_HINTS_NO_MEDIA=1` turns [`media_slots`] off (A/B measurements).
fn media_slots_enabled() -> bool {
    std::env::var_os("LUME_HINTS_NO_MEDIA").is_none()
}

fn reading_order(r: &Rect) -> (i64, i64) {
    ((r.y / 14.0) as i64, r.x as i64)
}

fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.intersect(b).is_some()
}

fn inside(inner: &Rect, outer: &Rect) -> bool {
    inner.x >= outer.x - 1.0
        && inner.y >= outer.y - 1.0
        && inner.x + inner.w <= outer.x + outer.w + 1.0
        && inner.y + inner.h <= outer.y + outer.h + 1.0
}

/// Whether `media` sits wholly above `link` (sharing columns) or wholly to its left (sharing rows).
pub fn media_beside_link(media: &Rect, link: &Rect) -> bool {
    let above = media.y + media.h <= link.y + 2.0
        && media.x < link.x + link.w
        && media.x + media.w > link.x;
    let left = media.x + media.w <= link.x + 2.0
        && media.y < link.y + link.h
        && media.y + media.h > link.y;
    above || left
}

/// A box of a card that may be its hidden media: large, beside one of the card's links, and with
/// a big part that no target found so far touches (a click must not land on another control).
pub fn media_candidate(rect: &Rect, links: &[Rect], targets: &[Rect]) -> bool {
    rect.w >= MEDIA_MIN_W
        && rect.h >= MEDIA_MIN_H
        && links.iter().any(|l| media_beside_link(rect, l))
        && clear_of_targets(*rect, targets).is_some()
}

/// The link of a card, seen by [`accept_media`].
#[derive(Debug, Clone)]
pub struct CardLink {
    pub rect: Rect,
    pub name: String,
}

/// Final check of a media box before it becomes a target, and the part of it that is clicked:
/// - the card's title (a named link) sits right under or beside it, as in every video/article
///   card, so a decorative image or a padded box next to some random link does not qualify;
/// - only its part inside the window's content counts (a thumbnail scrolled half under the
///   toolbar gets its pill and click on the visible half), and that part must still be big;
/// - no target found so far touches the part that is kept ([`clear_of_targets`]), so the click
///   lands on nothing else.
pub fn accept_media(
    media: &Rect,
    card_links: &[CardLink],
    targets: &[Rect],
    content: &Rect,
) -> Option<Rect> {
    let titled = card_links.iter().any(|l| {
        let gap = (l.rect.y - (media.y + media.h)).max(l.rect.x - (media.x + media.w));
        l.name.chars().count() >= MEDIA_TITLE_MIN_CHARS
            && media_beside_link(media, &l.rect)
            && gap <= MEDIA_TITLE_GAP
    });
    if !titled {
        return None;
    }
    let shown = media.intersect(content)?;
    clear_of_targets(shown, targets)
}

/// The largest part of `media` that no target touches, cutting along the side of each target
/// that loses the least, as long as it stays big enough to be media. A corner button or the
/// edge of a sticky header is cut away; a target over the middle leaves nothing usable.
pub fn clear_of_targets(media: Rect, targets: &[Rect]) -> Option<Rect> {
    let big = |r: &Rect| r.w >= MEDIA_MIN_W && r.h >= MEDIA_MIN_H;
    let mut r = media;
    for _ in 0..8 {
        let Some(t) = targets.iter().find(|t| overlaps(&r, t)) else {
            return big(&r).then_some(r);
        };
        let (right, bottom) = (r.x + r.w, r.y + r.h);
        let cuts = [
            Rect { x: r.x, y: t.y + t.h, w: r.w, h: bottom - (t.y + t.h) },
            Rect { x: r.x, y: r.y, w: r.w, h: t.y - r.y },
            Rect { x: t.x + t.w, y: r.y, w: right - (t.x + t.w), h: r.h },
            Rect { x: r.x, y: r.y, w: t.x - r.x, h: r.h },
        ];
        r = cuts.into_iter().filter(&big).max_by(|a, b| a.area().total_cmp(&b.area()))?;
    }
    None
}

/// The part of a card left of, or above, everything the card exposes, when it has the shape of
/// media (a thumbnail, not a strip of padding) and is beside one of the card's links.
///
/// YouTube's newer cards (`yt-lockup-view-model`) put the `aria-hidden` thumbnail link straight
/// inside the card, so not even an empty box is left: only the card's own box still covers it.
pub fn empty_media_region(
    card: &Rect,
    kids: &[Rect],
    links: &[Rect],
    targets: &[Rect],
) -> Option<Rect> {
    let kids: Vec<&Rect> = kids.iter().filter(|k| k.w >= 1.0 && k.h >= 1.0).collect();
    let top = kids.iter().map(|k| k.y).reduce(f64::min)?;
    let left = kids.iter().map(|k| k.x).reduce(f64::min)?;
    let above = Rect { x: card.x, y: card.y, w: card.w, h: top - card.y };
    let beside = Rect { x: card.x, y: card.y, w: left - card.x, h: card.h };
    [above, beside].into_iter().find(|r| {
        let aspect = r.w / r.h.max(1.0);
        r.w >= REGION_MIN_W
            && r.h >= REGION_MIN_H
            && REGION_ASPECT.contains(&aspect)
            && media_candidate(r, links, targets)
    })
}

/// Text that belongs to an object itself, beyond the placeholders of its child objects.
pub fn text_is_own(text: &str) -> bool {
    const EMBEDDED_OBJECT: char = '\u{fffc}';
    text.chars().any(|c| c != EMBEDDED_OBJECT && !c.is_whitespace())
}

/// Card media hidden from assistive tech, in web pages only.
///
/// Video and article cards often mark the big thumbnail link `aria-hidden` because the title
/// link beside it goes to the same place (YouTube's `a#thumbnail`). The browser then drops the
/// link, its image and every badge inside it from the tree, and only an empty box is left where
/// the thumbnail is drawn. Starting from the visible text links of the page, this climbs to the
/// first container that also holds a large empty box wholly above or to the left of the link
/// (or, when the hidden link was the card's direct child, an empty media-shaped part of the card
/// itself) and offers it as a target: a click on its center lands on the hidden link. The
/// hidden link's address cannot be read over AT-SPI, so "same destination" stands on the card's
/// shape instead: a few links and a named title right beside the media ([`accept_media`]).
/// Whether the page listens for clicks there is not visible over AT-SPI either: Chromium names
/// the actions of every object "doDefault" and "showContextMenu", with empty descriptions.
///
/// Native apps never take part (their links have no page). Cost: one round trip per level for
/// the ancestors (siblings share them) plus the containers that stick out above or left of a
/// link, capped by [`MEDIA_MAX_CALLS`]; the caller also caps the time. Returns the targets and
/// whether the search finished within the call cap.
async fn media_slots(
    conn: &zbus::Connection,
    read: &[(A11yElement, Option<f64>)],
    mapping: WindowMapping,
    win: &WmWindow,
    pages: &[Found],
) -> (Vec<A11yElement>, bool) {
    let content = mapping.content;
    let max_card = content.area() * MEDIA_MAX_CARD_FRACTION;
    let web_links: Vec<usize> = read
        .iter()
        .enumerate()
        .filter(|(_, (e, page))| page.is_some() && e.role == "link" && !e.offscreen)
        .map(|(i, _)| i)
        .collect();
    if web_links.is_empty() {
        return (Vec::new(), true);
    }
    let targets: Vec<Rect> = read
        .iter()
        .filter(|(e, _)| !e.offscreen)
        .map(|(e, _)| e.rect)
        .collect();
    // The pages on screen: a box is clicked only on the part its page shows (the browser's own
    // toolbar is window content too, and a thumbnail scrolled up sits behind it).
    // The pages come from the collection itself (no second search of the tree).
    let viewports: Vec<Rect> = join_all(pages.iter().take(8).map(|(page, unit)| async move {
        let area = extents(conn, page).await?;
        mapping.to_global(area, unit.unwrap_or(1.0)).intersect(&content)
    }))
    .await
    .into_iter()
    .flatten()
    .collect();
    let mut links: Vec<usize> = web_links
        .iter()
        .copied()
        .filter(|&i| read[i].0.rect.h <= MEDIA_LINK_MAX_H)
        .collect();
    links.sort_by_key(|&i| reading_order(&read[i].0.rect));
    links.truncate(MEDIA_MAX_LINKS);
    let unit_of = |i: usize| read[i].1.unwrap_or(1.0);
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let max_calls = media_max_calls();
    let spend = |n: usize| calls.fetch_add(n, std::sync::atomic::Ordering::Relaxed) + n;

    // One round trip per level: each ancestor's box and its own parent are asked together.
    spend(links.len());
    let first: Vec<(usize, Option<ObjRef>)> = stream::iter(links)
        .map(|i| async move { (i, parent(conn, &read[i].0.obj).await) })
        .buffer_unordered(MEDIA_PARALLEL)
        .collect()
        .await;
    let mut climbing: Vec<(usize, ObjRef)> =
        first.into_iter().filter_map(|(i, p)| Some((i, p?))).collect();
    let mut examined: HashSet<ObjRef> = HashSet::new();
    let mut taken: HashSet<ObjRef> = HashSet::new();
    let mut out = Vec::new();
    let targets = &targets;
    let viewports = &viewports;
    let spend = &spend;
    for _ in 0..MEDIA_CLIMB {
        if climbing.is_empty() {
            break;
        }
        let mut by_ancestor: HashMap<ObjRef, usize> = HashMap::new();
        for (i, a) in climbing.drain(..) {
            by_ancestor.entry(a).or_insert(i);
        }
        // A container is judged with every link inside it, whichever link reached it first, so
        // a later (deeper) link of the same card would get the same answer and the same parent.
        by_ancestor.retain(|a, _| examined.insert(a.clone()));
        if spend(2 * by_ancestor.len()) > max_calls {
            return (out, false);
        }
        let boxes: Vec<(ObjRef, usize, Rect, Option<ObjRef>)> = stream::iter(by_ancestor)
            .map(|(a, i)| async move {
                let (area, up) = tokio::join!(extents(conn, &a), parent(conn, &a));
                Some((a, i, mapping.to_global(area?, unit_of(i)), up))
            })
            .buffer_unordered(MEDIA_PARALLEL)
            .filter_map(|x| async move { x })
            .collect()
            .await;

        let mut open = Vec::new();
        for (a, i, card, up) in boxes {
            if card.area() > max_card {
                continue;
            }
            let card_links: Vec<CardLink> = web_links
                .iter()
                .map(|&j| &read[j].0)
                .filter(|e| inside(&e.rect, &card))
                .map(|e| CardLink { rect: e.rect, name: e.name.clone() })
                .collect();
            // A list, a menu or a nav: anything above it is bigger still.
            if card_links.len() > MEDIA_CARD_MAX_LINKS {
                continue;
            }
            let sticks_out = card_links.iter().any(|l| {
                l.rect.h <= MEDIA_LINK_MAX_H
                    && (l.rect.y - card.y >= MEDIA_MIN_H || l.rect.x - card.x >= MEDIA_MIN_W)
            });
            if sticks_out {
                open.push((a, i, card, card_links, up));
            } else if let Some(up) = up {
                climbing.push((i, up));
            }
        }
        let opened: Vec<_> = stream::iter(open)
            .map(|(a, i, card, card_links, up)| async move {
                let rects: Vec<Rect> = card_links.iter().map(|l| l.rect).collect();
                let found =
                    media_in(conn, (&a, card), &rects, targets, mapping, unit_of(i), spend).await;
                // The innermost page showing the card's links.
                let viewport = viewports
                    .iter()
                    .filter(|v| card_links.iter().any(|l| v.contains(l.rect.center().0, l.rect.center().1)))
                    .min_by(|a, b| a.area().total_cmp(&b.area()));
                let slot = found.and_then(|(obj, rect)| {
                    let shown = viewport.and_then(|v| accept_media(&rect, &card_links, targets, v));
                    if shown.is_none() {
                        media_trace("refused by accept_media", &rect);
                    }
                    shown.map(|shown| (obj, shown, rect))
                });
                (i, card_links, up, slot)
            })
            .buffer_unordered(MEDIA_PARALLEL)
            .collect()
            .await;
        for (i, card_links, up, slot) in opened {
            match slot {
                Some((obj, shown, whole)) => {
                    if !taken.insert(obj.clone()) {
                        continue;
                    }
                    let (cx, cy) = shown.center();
                    out.push(A11yElement {
                        role: "media",
                        name: media_name(&whole, &card_links),
                        rect: shown,
                        window_id: win.id.clone(),
                        app_id: win.app_id.clone(),
                        output: win.output.clone(),
                        focused_window: win.focused,
                        editable: false,
                        offscreen: !content.contains(cx, cy),
                        states: 1 << STATE_SHOWING | 1 << STATE_VISIBLE,
                        obj,
                    });
                }
                // The link that reached the card climbs for all of them (they share the parent).
                None => {
                    if let Some(up) = up {
                        climbing.push((i, up));
                    }
                }
            }
        }
        if calls.load(std::sync::atomic::Ordering::Relaxed) > max_calls {
            return (out, false);
        }
    }
    (out, true)
}

/// Names hidden media after the card's title: the longest-named link right beside it (the avatar
/// and channel links are beside it too, with shorter names).
fn media_name(media: &Rect, links: &[CardLink]) -> String {
    links
        .iter()
        .filter(|l| media_beside_link(media, &l.rect))
        .filter(|l| {
            let gap = (l.rect.y - (media.y + media.h)).max(l.rect.x - (media.x + media.w));
            gap <= MEDIA_TITLE_GAP
        })
        .max_by_key(|l| l.name.chars().count())
        .map(|l| l.name.clone())
        .unwrap_or_default()
}

/// The hidden media of one card container, if it has one (see [`media_slots`]): an empty child
/// box first, else the empty part of the card itself ([`empty_media_region`]). Fails closed: a
/// child whose box or text cannot be read means no media.
async fn media_in(
    conn: &zbus::Connection,
    card: (&ObjRef, Rect),
    links: &[Rect],
    targets: &[Rect],
    mapping: WindowMapping,
    unit: f64,
    spend: &impl Fn(usize) -> usize,
) -> Option<(ObjRef, Rect)> {
    let (card, card_rect) = card;
    spend(1);
    let kids = children(conn, card).await;
    if kids.is_empty() || kids.len() > MEDIA_MAX_CHILDREN {
        media_trace(&format!("{} children", kids.len()), &card_rect);
        return None;
    }
    spend(kids.len());
    let boxes: Vec<(ObjRef, Option<Rect>)> = stream::iter(kids)
        .map(|kid| async move {
            let rect = extents(conn, &kid).await.map(|a| mapping.to_global(a, unit));
            (kid, rect)
        })
        .buffer_unordered(MEDIA_PARALLEL)
        .collect()
        .await;
    let candidates: Vec<(ObjRef, Rect)> = boxes
        .iter()
        .filter_map(|(kid, rect)| Some((kid.clone(), (*rect)?)))
        .filter(|(_, rect)| media_candidate(rect, links, targets))
        .collect();
    spend(2 * candidates.len());
    let checked: Vec<Option<(ObjRef, Rect)>> = stream::iter(candidates)
        .map(|(kid, rect)| async move {
            let (role, count) = tokio::join!(read_role(conn, &kid), child_count(conn, &kid));
            let empty_box = role.is_some_and(|r| MEDIA_BOX_ROLES.contains(&r)) && count == Some(0);
            empty_box.then_some((kid, rect))
        })
        .buffer_unordered(MEDIA_PARALLEL)
        .collect()
        .await;
    if let Some(found) = checked
        .into_iter()
        .flatten()
        .max_by(|a, b| a.1.area().total_cmp(&b.1.area()))
    {
        return Some(found);
    }
    // The card's empty part is measured against everything the card exposes: one child whose
    // box could not be read and that part may not be empty at all.
    let Some(rects) = boxes.iter().map(|(_, r)| *r).collect::<Option<Vec<Rect>>>() else {
        media_trace("a child without a box", &card_rect);
        return None;
    };
    let Some(region) = empty_media_region(&card_rect, &rects, links, targets) else {
        media_trace(&format!("no empty region beside {} children", rects.len()), &card_rect);
        return None;
    };
    // A paragraph whose link sits a few lines down also leaves an "empty" part: its text.
    spend(1);
    let text: Option<String> = call(conn, card, TEXT, "GetText", &(0i32, -1i32))
        .await
        .and_then(|t| t.body().deserialize().ok());
    let ok = text.as_deref().is_some_and(|t| !text_is_own(t));
    if !ok {
        media_trace(&format!("own text {:?}", text.as_deref().map(text_is_own)), &card_rect);
    }
    ok.then(|| (card.clone(), region))
}

/// Matches a compositor window against enumerated AT-SPI frames.
///
/// When `win_pid` is known, matching is strictly restricted to frames owned by that PID so
/// separate processes sharing an identical title (e.g. two terminals titled `~`) never steal
/// each other's accessibility tree. Within the same PID, multiple windows are disambiguated by
/// geometry compatibility, title, `STATE_ACTIVE`, and an already-claimed `used` set.
pub fn match_frame_for_window(
    frames: &[FrameInfo],
    win: &WmWindow,
    win_pid: Option<u32>,
    used: &HashSet<ObjRef>,
) -> Option<FrameInfo> {
    let wanted = win.title.trim();

    let candidates: Vec<&FrameInfo> = frames
        .iter()
        .filter(|f| !used.contains(&f.obj))
        .filter(|f| match win_pid {
            Some(pid) => f.pid == Some(pid),
            None => true,
        })
        .collect();

    if candidates.is_empty() {
        return None;
    }

    let geom_ok = |f: &FrameInfo| -> bool {
        f.extents
            .is_none_or(|ext| WindowMapping::derive(win, ext).is_some())
    };
    let size_diff = |f: &FrameInfo| -> i32 {
        f.extents
            .map_or(i32::MAX / 2, |ext| {
                (ext.2 - win.width).abs() + (ext.3 - win.height).abs()
            })
    };

    if win_pid.is_some() {
        // Prefer frames whose geometry matches the compositor window; rank by title match,
        // active-state agreement (for identical sibling windows), and closest dimensions.
        let mut best: Option<((u8, u8, u8, i32), &FrameInfo)> = None;
        for f in candidates {
            let g_ok = geom_ok(f);
            let title_rank = if !wanted.is_empty() && !f.name.is_empty() && f.name == wanted {
                0u8
            } else if !wanted.is_empty()
                && f.name.len() > 3
                && (wanted.contains(f.name.as_str()) || f.name.contains(wanted))
            {
                1u8
            } else if g_ok && f.extents.is_some() {
                2u8
            } else {
                continue;
            };
            if !g_ok {
                continue;
            }
            let active_rank = if f.active == win.focused { 0u8 } else { 1u8 };
            let key = (title_rank, active_rank, if f.extents.is_some() { 0 } else { 1 }, size_diff(f));
            if best.is_none_or(|(best_key, _)| key < best_key) {
                best = Some((key, f));
            }
        }
        return best.map(|(_, f)| f.clone());
    }

    // Legacy fallback when no compositor PID is provided: require exact or unique substring title
    // and prefer geometry + active-state agreement.
    if wanted.is_empty() {
        return None;
    }
    let exact: Vec<&FrameInfo> = candidates
        .iter()
        .copied()
        .filter(|f| !f.name.is_empty() && f.name == wanted && geom_ok(f))
        .collect();
    if !exact.is_empty() {
        return exact
            .into_iter()
            .min_by_key(|f| (if f.active == win.focused { 0u8 } else { 1u8 }, size_diff(f)))
            .cloned();
    }
    let close: Vec<&FrameInfo> = candidates
        .iter()
        .copied()
        .filter(|f| {
            f.name.len() > 3
                && (wanted.contains(f.name.as_str()) || f.name.contains(wanted))
                && geom_ok(f)
        })
        .collect();
    if close.len() == 1 {
        return Some(close[0].clone());
    }
    None
}

async fn bus_unix_pid(conn: &zbus::Connection, bus_name: &str) -> Option<u32> {
    let reply = tokio::time::timeout(
        CALL_TIMEOUT,
        conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetConnectionUnixProcessID",
            &(bus_name,),
        ),
    )
    .await
    .ok()?
    .ok()?;
    reply.body().deserialize::<u32>().ok()
}

async fn list_all_frames(conn: &zbus::Connection) -> Result<Vec<FrameInfo>, String> {
    let root = ObjRef {
        bus: REGISTRY.into(),
        path: ROOT.into(),
    };
    let apps = children(conn, &root).await;
    if apps.is_empty() {
        return Err("no application is exposing AT-SPI accessibility".into());
    }
    let frames: Vec<FrameInfo> = stream::iter(apps)
        .map(|app| async move {
            let (app_pid, kids) = tokio::join!(bus_unix_pid(conn, &app.bus), children(conn, &app));
            let app_bus = app.bus;
            stream::iter(kids)
                .map(move |f| {
                    let app_bus = app_bus.clone();
                    async move {
                        let pid = if f.bus == app_bus {
                            app_pid
                        } else {
                            bus_unix_pid(conn, &f.bus).await
                        };
                        let (name, states, ext) = tokio::join!(
                            property(conn, &f, "Name"),
                            read_states(conn, &f),
                            extents(conn, &f),
                        );
                        let active = states.is_some_and(|s| (s >> STATE_ACTIVE) & 1 == 1);
                        FrameInfo {
                            obj: f,
                            name: name.unwrap_or_default().trim().to_string(),
                            pid,
                            active,
                            extents: ext,
                        }
                    }
                })
                .buffered(8)
                .collect::<Vec<_>>()
                .await
        })
        .buffer_unordered(16)
        .flat_map(stream::iter)
        .collect()
        .await;
    Ok(frames)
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
        conn.call_method(
            Some(obj.bus.as_str()),
            obj.path.as_str(),
            Some(iface),
            method,
            body,
        ),
    )
    .await
    .ok()?
    .ok()
}

async fn property(conn: &zbus::Connection, obj: &ObjRef, name: &str) -> Option<String> {
    let reply = call(
        conn,
        obj,
        "org.freedesktop.DBus.Properties",
        "Get",
        &(ACCESSIBLE, name),
    )
    .await?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    String::try_from(value).ok()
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
        .map(|(bus, path)| ObjRef {
            bus,
            path: path.as_str().to_string(),
        })
        .collect()
}

async fn extents(conn: &zbus::Connection, obj: &ObjRef) -> Option<(i32, i32, i32, i32)> {
    let reply = call(conn, obj, COMPONENT, "GetExtents", &(COORD_WINDOW,)).await?;
    let body = reply.body();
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
    call(conn, obj, ACCESSIBLE, "GetRole", &())
        .await?
        .body()
        .deserialize()
        .ok()
}

async fn parent(conn: &zbus::Connection, obj: &ObjRef) -> Option<ObjRef> {
    let reply = call(
        conn,
        obj,
        "org.freedesktop.DBus.Properties",
        "Get",
        &(ACCESSIBLE, "Parent"),
    )
    .await?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    to_refs(vec![<(String, OwnedObjectPath)>::try_from(value).ok()?]).pop()
}

async fn child_count(conn: &zbus::Connection, obj: &ObjRef) -> Option<i32> {
    let reply = call(
        conn,
        obj,
        "org.freedesktop.DBus.Properties",
        "Get",
        &(ACCESSIBLE, "ChildCount"),
    )
    .await?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    i32::try_from(value).ok()
}

async fn toolkit(conn: &zbus::Connection, frame: &ObjRef) -> Option<String> {
    let app = parent(conn, frame).await?;
    let body = ("org.a11y.atspi.Application", "ToolkitName");
    let reply = call(conn, &app, "org.freedesktop.DBus.Properties", "Get", &body).await?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    String::try_from(value).ok()
}

/// Detects Chromium's scaled-monitor quirk where toolbar coordinates are logical pixels
/// while web document extents are reported in device pixels.
pub fn page_unit(page: (i32, i32, i32, i32), frame: (i32, i32, i32, i32), scale: f64) -> f64 {
    const SLACK: i32 = 24;
    let right = page.0 + page.2 - frame.2;
    let bottom = page.1 + page.3 - frame.3;
    let fills_window = right.abs() <= SLACK && bottom.abs() <= SLACK;
    if fills_window { 1.0 } else { scale }
}

type MatchRule<'a> = (
    Vec<i32>,
    i32,
    HashMap<&'a str, &'a str>,
    i32,
    Vec<i32>,
    i32,
    Vec<&'a str>,
    i32,
    bool,
);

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
        HashMap::new(),
        MATCH_ALL,
        role_bits,
        MATCH_ANY,
        Vec::new(),
        MATCH_ALL,
        false,
    );
    let body = (rule, SORT_CANONICAL, MAX_MATCHES, true);
    let reply = call(conn, root, COLLECTION, "GetMatches", &body).await?;
    reply
        .body()
        .deserialize::<Vec<(String, OwnedObjectPath)>>()
        .ok()
        .map(to_refs)
}

type Found = (ObjRef, Option<f64>);

fn interactive_roles() -> impl Iterator<Item = u32> {
    INTERACTIVE_ROLES.iter().map(|(role, _)| *role)
}

/// Interactive objects of a window, and the pages (documents) found on the way.
async fn find_interactive(
    conn: &zbus::Connection,
    frame: &ObjRef,
    outer: (i32, i32, i32, i32),
    page_scale: f64,
) -> (Vec<Found>, Vec<Found>) {
    let Some(chrome) = matches(conn, frame, interactive_roles(), STATE_SHOWING).await else {
        return (walk(conn, frame, outer, page_scale).await, Vec::new());
    };
    let mut all_pages: Vec<Found> = Vec::new();
    let chrome = chrome.into_iter().map(|obj| (obj, None));
    let mut inside: Vec<Found> = Vec::new();
    let mut pending: Vec<Found> = vec![(frame.clone(), None)];
    let mut seen = HashSet::from([frame.clone()]);
    for _ in 0..4 {
        let found = join_all(
            pending
                .drain(..)
                .map(|parent| pages_in(conn, parent, outer, page_scale)),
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
        all_pages.extend(pages.iter().cloned());
        let found = join_all(pages.iter().cloned().map(|page| controls_in(conn, page))).await;
        inside.extend(found.into_iter().flatten());
        pending = pages;
    }
    let mut unique = HashSet::new();
    let out: Vec<Found> = inside
        .into_iter()
        .chain(chrome)
        .filter(|(obj, _)| unique.insert(obj.clone()))
        .collect();
    if out.is_empty() {
        (walk(conn, frame, outer, page_scale).await, Vec::new())
    } else {
        (out, all_pages)
    }
}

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
    found
        .unwrap_or_default()
        .into_iter()
        .map(|obj| (obj, unit))
        .collect()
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
    extents(conn, page)
        .await
        .map_or(page_scale, |area| page_unit(area, outer, page_scale))
}

async fn walk(
    conn: &zbus::Connection,
    frame: &ObjRef,
    outer: (i32, i32, i32, i32),
    page_scale: f64,
) -> Vec<Found> {
    let mut level: Vec<Found> = vec![(frame.clone(), None)];
    let mut out = Vec::new();
    let mut visited = 0usize;
    for _ in 0..32 {
        if level.is_empty() || visited > 3000 || out.len() >= MAX_MATCHES as usize {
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
    win: &WmWindow,
) -> Option<A11yElement> {
    let (role, name, states, area) = tokio::join!(
        read_role(conn, &obj),
        property(conn, &obj, "Name"),
        read_states(conn, &obj),
        extents(conn, &obj),
    );
    let role = role_label(role?)?;
    let states = states?;
    let area = area.filter(|(x, y, w, h)| *w >= 6 && *h >= 6 && !(*x < -30_000 || *y < -30_000))?;
    if states >> STATE_DEFUNCT & 1 == 1 {
        return None;
    }
    let editable = matches!(role, "entry" | "password") || states >> STATE_EDITABLE & 1 == 1;
    if role == "text" && !editable {
        return None;
    }
    let mut name = name
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if name.is_empty() {
        name = property(conn, &obj, "Description").await.unwrap_or_default();
    }
    let rect = mapping.to_global(area, page.unwrap_or(1.0));
    let (cx, cy) = rect.center();
    let is_shown = if page.is_some() {
        (states >> STATE_VISIBLE & 1 == 1) || (states >> STATE_SHOWING & 1 == 1)
    } else {
        states >> STATE_SHOWING & 1 == 1
    };
    let offscreen = !is_shown || !mapping.content.contains(cx, cy);
    Some(A11yElement {
        role: if role == "text" { "entry" } else { role },
        name: name.chars().take(90).collect(),
        rect,
        window_id: win.id.clone(),
        app_id: win.app_id.clone(),
        output: win.output.clone(),
        focused_window: win.focused,
        editable,
        offscreen,
        states,
        obj,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_wm::{WmOutput, WmWorkspace};

    fn sample_win(x: i32, y: i32, w: i32, h: i32) -> WmWindow {
        WmWindow {
            id: "win-1".into(),
            app_id: "firefox".into(),
            title: "LumeOS - Firefox".into(),
            workspace_id: 1,
            output: "DP-1".into(),
            x,
            y,
            width: w,
            height: h,
            focused: true,
            floating: false,
            fullscreen: false,
            minimized: false,
            pid: 0,
        }
    }

    #[test]
    fn window_mapping_handles_ssd_titlebar_and_client_shadows() {
        // SSD window: compositor height includes 32px titlebar; client frame has 0 inset.
        let win = sample_win(100, 50, 1200, 832);
        let map = WindowMapping::derive(&win, (0, 0, 1200, 800)).unwrap();
        assert_eq!(map.inset, 0.0);
        assert_eq!(map.titlebar, 32.0);
        assert_eq!(map.origin_x, 100.0);
        assert_eq!(map.origin_y, 82.0);
        let r = map.to_global((10, 20, 80, 30), 1.0);
        assert_eq!(r, Rect { x: 110.0, y: 102.0, w: 80.0, h: 30.0 });

        // Floating Firefox reporting (20, 20) shadow origin and 20px inset per side.
        let ff = sample_win(200, 100, 1000, 700);
        let map_ff = WindowMapping::derive(&ff, (20, 20, 1040, 740)).unwrap();
        assert_eq!(map_ff.inset, 20.0);
        assert_eq!(map_ff.titlebar, 0.0);
        assert_eq!(map_ff.origin_x, 160.0);
        assert_eq!(map_ff.origin_y, 60.0);

        // Wildly mismatched dimensions must be rejected rather than guessed.
        assert!(WindowMapping::derive(&win, (0, 0, 500, 500)).is_none());
    }

    #[test]
    fn page_unit_detects_chromium_scaled_document_quirk() {
        // Page fills window in logical pixels -> unit 1.0.
        assert_eq!(page_unit((0, 80, 1200, 720), (0, 0, 1200, 800), 1.5), 1.0);
        // Page reported in 1.5x device pixels -> unit 1.5.
        assert_eq!(page_unit((0, 120, 1800, 1080), (0, 0, 1200, 800), 1.5), 1.5);
    }

    #[test]
    fn dedup_drops_offscreen_oversized_and_overlapping_centers() {
        let viewport = Rect { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 };
        let mk = |name: &str, x: f64, y: f64, w: f64, h: f64, offscreen: bool| A11yElement {
            role: "button",
            name: name.into(),
            rect: Rect { x, y, w, h },
            window_id: "win-1".into(),
            app_id: "app".into(),
            output: "DP-1".into(),
            focused_window: true,
            editable: false,
            offscreen,
            states: 1 << STATE_SHOWING,
            obj: ObjRef { bus: ":1.1".into(), path: "/p".into() },
        };
        let list = vec![
            mk("Save", 100.0, 100.0, 80.0, 30.0, false),
            mk("Save inner", 102.0, 101.0, 76.0, 28.0, false), // duplicate center within 10px
            mk("Offscreen", 100.0, 900.0, 80.0, 30.0, true),
            mk("Giant", 0.0, 0.0, 990.0, 790.0, false),
            mk("Cancel", 220.0, 100.0, 80.0, 30.0, false),
        ];
        let kept = filter_and_dedup_elements(list, viewport, false);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].name, "Save");
        assert_eq!(kept[1].name, "Cancel");
    }

    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    fn link(rect: Rect, name: &str) -> CardLink {
        CardLink { rect, name: name.into() }
    }

    #[test]
    fn media_beside_its_card_links_is_a_candidate() {
        // YouTube home grid (Gabriel's screenshot): thumbnail above the title and channel links.
        let thumb = r(221.0, 315.0, 565.0, 317.0);
        let title = r(285.0, 650.0, 445.0, 64.0);
        let channel = r(285.0, 720.0, 50.0, 22.0);
        let menu = r(756.0, 655.0, 30.0, 30.0);
        assert!(media_candidate(&thumb, &[title, channel], &[title, channel, menu]));
        // Search list: thumbnail to the left of the title.
        let thumb = r(448.0, 705.0, 500.0, 281.0);
        let title = r(964.0, 705.0, 600.0, 26.0);
        assert!(media_candidate(&thumb, &[title], &[title]));
    }

    #[test]
    fn media_candidate_rejects_targets_small_boxes_and_boxes_below() {
        let title = r(285.0, 650.0, 445.0, 64.0);
        let thumb = r(221.0, 315.0, 565.0, 317.0);
        // A box covered by a target (a visible image link) is not hidden media: a click on it
        // would land on that target.
        assert!(!media_candidate(&thumb, &[title], &[thumb]));
        assert!(!media_candidate(&thumb, &[title], &[r(200.0, 300.0, 600.0, 300.0)]));
        // Too small to be a thumbnail (an avatar).
        assert!(!media_candidate(&r(221.0, 650.0, 40.0, 40.0), &[title], &[]));
        // Below or to the right of the link: not this card's media.
        assert!(!media_candidate(&r(221.0, 760.0, 565.0, 317.0), &[title], &[]));
        assert!(!media_candidate(&r(800.0, 600.0, 300.0, 200.0), &[title], &[]));
        // Above but in another column.
        assert!(!media_candidate(&r(810.0, 315.0, 565.0, 317.0), &[title], &[]));
    }

    #[test]
    fn accept_media_wants_a_title_right_beside_it() {
        let content = r(0.0, 100.0, 1280.0, 800.0);
        let thumb = r(221.0, 315.0, 565.0, 317.0);
        let title = link(r(285.0, 650.0, 445.0, 64.0), "xQc Lets Chat Decide What Goes Wrong");
        assert_eq!(accept_media(&thumb, std::slice::from_ref(&title), &[], &content), Some(thumb));
        // A decorative image above a short link ("More", "Next") is not a card.
        let more = link(r(285.0, 650.0, 60.0, 20.0), "More");
        assert_eq!(accept_media(&thumb, &[more], &[], &content), None);
        // A named link far below the image is not its title.
        let far = link(r(285.0, 760.0, 445.0, 24.0), "A long link far below the picture");
        assert_eq!(accept_media(&thumb, &[far], &[], &content), None);
        // A sticky header over the top of the image: only the part below it is kept.
        let header = r(0.0, 300.0, 1280.0, 56.0);
        assert_eq!(accept_media(&thumb, std::slice::from_ref(&title), &[header], &content), Some(r(221.0, 356.0, 565.0, 276.0)));
        // A target over the middle of the image leaves no big part to click.
        let banner = r(150.0, 340.0, 700.0, 270.0);
        assert_eq!(accept_media(&thumb, &[title], &[banner], &content), None);
    }

    #[test]
    fn clear_of_targets_cuts_away_corner_buttons() {
        let thumb = r(123.0, 470.0, 348.0, 238.0);
        // The card's menu button reaching 6 px into the bottom-right corner.
        let menu = r(431.0, 702.0, 40.0, 40.0);
        assert_eq!(clear_of_targets(thumb, &[menu]), Some(r(123.0, 470.0, 348.0, 232.0)));
        // Nothing touches it: kept whole.
        assert_eq!(clear_of_targets(thumb, &[r(0.0, 0.0, 50.0, 50.0)]), Some(thumb));
    }

    #[test]
    fn accept_media_keeps_only_the_visible_part_of_a_scrolled_thumbnail() {
        let content = r(0.0, 221.0, 1280.0, 700.0);
        let title = link(r(123.0, 424.0, 348.0, 23.0), "Stealth planes are actually insane");
        // Half under the browser's toolbar: pill and click go to the visible half.
        let thumb = r(123.0, 140.0, 348.0, 272.0);
        assert_eq!(accept_media(&thumb, std::slice::from_ref(&title), &[], &content), Some(r(123.0, 221.0, 348.0, 191.0)));
        // Almost all under it: not worth a target.
        let thumb = r(123.0, -40.0, 348.0, 288.0);
        let low = link(r(123.0, 260.0, 348.0, 23.0), "Stealth planes are actually insane");
        assert_eq!(accept_media(&thumb, &[low], &[], &content), None);
    }

    #[test]
    fn empty_media_region_covers_a_lockup_thumbnail_but_not_padding_or_text() {
        // yt-lockup-view-model in the grid: the card exposes only its metadata below the thumbnail.
        let card = r(123.0, 470.0, 348.0, 300.0);
        let meta = r(123.0, 708.0, 348.0, 62.0);
        let title = r(123.0, 708.0, 348.0, 45.0);
        let more = r(447.0, 708.0, 24.0, 24.0);
        let got = empty_media_region(&card, &[meta], &[title], &[title, more]).unwrap();
        assert_eq!(got, r(123.0, 470.0, 348.0, 238.0));
        // Search list: thumbnail to the left of the text column.
        let card = r(96.0, 325.0, 1200.0, 281.0);
        let text = r(612.0, 325.0, 684.0, 120.0);
        let title = r(612.0, 325.0, 216.0, 26.0);
        let got = empty_media_region(&card, &[text], &[title], &[title]).unwrap();
        assert_eq!(got, r(96.0, 325.0, 516.0, 281.0));
        // A strip of top padding is not media.
        let card = r(0.0, 0.0, 1200.0, 120.0);
        let link = r(20.0, 48.0, 200.0, 24.0);
        assert!(empty_media_region(&card, &[link], &[link], &[link]).is_none());
        // Tall enough but far too wide for media (a banner row above a link): aspect 10.
        let card = r(0.0, 0.0, 1000.0, 130.0);
        let link = r(20.0, 100.0, 200.0, 24.0);
        assert!(empty_media_region(&card, &[link], &[link], &[link]).is_none());
        // Nothing exposed at all: no region to measure against.
        assert!(empty_media_region(&card, &[], &[link], &[]).is_none());
    }

    #[test]
    fn own_text_ignores_child_placeholders() {
        assert!(!text_is_own(""));
        assert!(!text_is_own("\u{fffc}\u{fffc} \n\u{fffc}"));
        assert!(text_is_own("\u{fffc} Leia mais sobre o assunto \u{fffc}"));
    }

    #[test]
    fn media_is_named_after_the_card_title() {
        let thumb = r(96.0, 325.0, 500.0, 281.0);
        let links = vec![
            link(r(612.0, 381.0, 32.0, 26.0), "Go to channel NEJM Group"),
            link(r(612.0, 325.0, 216.0, 26.0), "What Is AlphaFold? | NEJM 5 minutes, 15 seconds"),
            link(r(612.0, 900.0, 400.0, 26.0), "A much longer link far away in the next row of results"),
        ];
        assert_eq!(media_name(&thumb, &links), "What Is AlphaFold? | NEJM 5 minutes, 15 seconds");
    }

    #[test]
    fn visible_windows_prioritizes_focused_and_filters_workspace_and_minimized() {
        let mut w1 = sample_win(0, 0, 600, 600);
        w1.id = "w1".into();
        w1.focused = false;
        let mut w2 = sample_win(600, 0, 600, 600);
        w2.id = "w2".into();
        w2.focused = true;
        let mut w3 = sample_win(0, 0, 600, 600);
        w3.id = "w3".into();
        w3.workspace_id = 2;
        w3.focused = false;
        let mut w4 = sample_win(0, 0, 600, 600);
        w4.id = "w4".into();
        w4.minimized = true;
        w4.focused = false;

        let wm = WmState {
            compositor: "lume-comp".into(),
            outputs: vec![WmOutput {
                id: 1,
                name: "DP-1".into(),
                make: String::new(),
                model: String::new(),
                serial: String::new(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                refresh_hz: 60.0,
                scale: 1.0,
                transform: 0,
                focused: true,
                active_workspace: 1,
                modes: vec![],
                mirror: None,
            }],
            workspaces: vec![WmWorkspace {
                id: 1,
                name: "1".into(),
                output: "DP-1".into(),
                active: true,
                windows: 2,
            }],
            windows: vec![w1, w2, w3, w4],
            focused_output: "DP-1".into(),
            focused_window: Some("w2".into()),
            ..Default::default()
        };

        let visible = visible_windows_for_query(&wm, Some("DP-1"));
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].id, "w2");
        assert_eq!(visible[1].id, "w1");
    }

    #[test]
    fn match_frame_separates_identical_titles_by_pid() {
        let mut w1 = sample_win(0, 32, 640, 768);
        w1.id = "term-1".into();
        w1.app_id = "foot".into();
        w1.title = "~".into();
        w1.focused = true;

        let mut w2 = sample_win(640, 32, 640, 768);
        w2.id = "term-2".into();
        w2.app_id = "foot".into();
        w2.title = "~".into();
        w2.focused = false;

        let mut w3 = sample_win(0, 400, 640, 400);
        w3.id = "term-no-a11y".into();
        w3.app_id = "foot".into();
        w3.title = "~".into();
        w3.focused = false;

        let frames = vec![
            FrameInfo {
                obj: ObjRef { bus: ":1.10".into(), path: "/f1".into() },
                name: "~".into(),
                pid: Some(1001),
                active: true,
                extents: Some((0, 0, 640, 736)),
            },
            FrameInfo {
                obj: ObjRef { bus: ":1.20".into(), path: "/f2".into() },
                name: "~".into(),
                pid: Some(1002),
                active: false,
                extents: Some((0, 0, 640, 736)),
            },
        ];

        let used = HashSet::new();
        let m1 = match_frame_for_window(&frames, &w1, Some(1001), &used).unwrap();
        assert_eq!(m1.obj.bus, ":1.10");

        let m2 = match_frame_for_window(&frames, &w2, Some(1002), &used).unwrap();
        assert_eq!(m2.obj.bus, ":1.20");

        // Process without AT-SPI must NOT steal a same-titled frame from another PID.
        assert!(match_frame_for_window(&frames, &w3, Some(1003), &used).is_none());
    }

    #[test]
    fn match_frame_disambiguates_same_pid_by_active_state_and_used_set() {
        let mut w_focus = sample_win(0, 32, 640, 768);
        w_focus.id = "ff-1".into();
        w_focus.title = "Mozilla Firefox".into();
        w_focus.focused = true;

        let mut w_other = sample_win(640, 32, 640, 768);
        w_other.id = "ff-2".into();
        w_other.title = "Mozilla Firefox".into();
        w_other.focused = false;

        let frames = vec![
            FrameInfo {
                obj: ObjRef { bus: ":1.30".into(), path: "/winA".into() },
                name: "Mozilla Firefox".into(),
                pid: Some(2000),
                active: false,
                extents: Some((0, 0, 640, 736)),
            },
            FrameInfo {
                obj: ObjRef { bus: ":1.30".into(), path: "/winB".into() },
                name: "Mozilla Firefox".into(),
                pid: Some(2000),
                active: true,
                extents: Some((0, 0, 640, 736)),
            },
        ];

        let mut used = HashSet::new();
        let m_focus = match_frame_for_window(&frames, &w_focus, Some(2000), &used).unwrap();
        assert_eq!(m_focus.obj.path, "/winB");
        used.insert(m_focus.obj.clone());

        let m_other = match_frame_for_window(&frames, &w_other, Some(2000), &used).unwrap();
        assert_eq!(m_other.obj.path, "/winA");
    }
}
