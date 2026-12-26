// SPDX-License-Identifier: GPL-3.0-only
//! Rubber-band (marquee) drag-to-select overlay for the folder pane.
//!
//! Wraps the scrollable view so pressing and dragging with the primary mouse
//! button anywhere in the file area draws a translucent accent selection box
//! and live-selects intersecting items in content coordinates (surviving
//! scrolling and supporting auto-scroll near the top/bottom edges).

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::clipboard::{DndDestinationRectangles, DndSource, IconSurface};
use cosmic::iced::clipboard::dnd::{self as wdnd, DndAction, DndDestinationRectangle, DndEvent, OfferEvent, SourceEvent};
use cosmic::iced::clipboard::mime::AllowedMimeTypes;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, InputMethod, Renderer as _, Shell, mouse, overlay, renderer};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::{Background, Border, Color, Event, Length, Point, Rectangle, Size, Vector, touch, window};

use lume_ui::shell::{fast_wheel::only_stopped, melt};

use crate::dnd::{DropTo, Dropped, Payload};

/// Minimum pointer travel (logical px) before a press turns into a marquee drag.
const DRAG_THRESHOLD: f32 = 5.0;
/// Right-edge strip reserved for the scrollable's scrollbar track.
const SCROLLBAR_GUARD: f32 = 14.0;
/// Top/bottom viewport margin (logical px) that triggers edge auto-scroll.
const AUTO_SCROLL_ZONE: f32 = 36.0;
/// Maximum edge auto-scroll speed (logical px per frame).
const AUTO_SCROLL_MAX_STEP: f32 = 18.0;

/// How long scrolling must stay idle before a stashed offset is flushed to `App`.
pub const SETTLE_DELAY: Duration = Duration::from_millis(120);

/// Result of checking whether a stashed scroll offset has settled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Settle {
    Idle,
    Wait(Instant),
    Flush((u64, f32, f32)),
}

/// Decides when a scroll viewport update from `FastWheel` needs to reach
/// `App::update` (`Message::Scrolled`), while tracking the live pixel offset
/// inside the widget tree so marquee hit-testing and drawing never lag behind.
#[derive(Debug, Default)]
pub struct ScrollFilter {
    scope: Option<(u64, u64)>,
    live_y: f32,
    last_app_y: f32,
    last_sent_y: f32,
    last_sent_h: f32,
    has_sent: bool,
    pending: Option<(u64, f32, f32)>,
    last_change: Option<Instant>,
}

/// How far a tab scrolled past the offset `App` has for it (`from`): `App` is
/// told once it rests, and takes it from here when it leaves the tab before.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parked {
    pub from: f32,
    pub y: f32,
    pub viewport_h: f32,
}

impl ScrollFilter {
    /// Synchronizes with `App` when the active tab or scan generation changed,
    /// or `App` moved `scroll_y` externally (navigation, zoom, keyboard reveal,
    /// auto-scroll). Echoes of our own emitted `Message::Scrolled` leave
    /// `live_y` and `pending` untouched.
    pub fn sync_from_app(&mut self, scope: (u64, u64), app_scroll_y: f32) {
        if self.scope != Some(scope) {
            self.scope = Some(scope);
            self.live_y = app_scroll_y;
            self.last_app_y = app_scroll_y;
            self.last_sent_y = app_scroll_y;
            self.last_sent_h = 0.0;
            self.has_sent = false;
            self.pending = None;
            self.last_change = None;
        } else if (app_scroll_y - self.last_app_y).abs() > 0.01 {
            self.last_app_y = app_scroll_y;
            if (app_scroll_y - self.last_sent_y).abs() > 0.01 {
                self.live_y = app_scroll_y;
                self.last_sent_y = app_scroll_y;
                self.pending = None;
                self.last_change = None;
            }
        }
    }

    pub fn live_y(&self) -> f32 {
        self.live_y
    }

    /// Returns the up-to-date scroll offset during `draw`, honoring external
    /// `App` updates even before the next `update` runs.
    pub fn effective_y(&self, scope: (u64, u64), app_scroll_y: f32) -> f32 {
        if self.scope != Some(scope)
            || ((app_scroll_y - self.last_app_y).abs() > 0.01
                && (app_scroll_y - self.last_sent_y).abs() > 0.01)
        {
            app_scroll_y
        } else {
            self.live_y
        }
    }

    /// Travel distance (logical px) after which a thumbnail-bearing listing
    /// notifies `App` mid-scroll to request thumbnails for the new range.
    pub fn band(viewport_h: f32) -> f32 {
        (viewport_h * 0.35).max(120.0)
    }

    /// Evaluates a raw `(tab_id, y, viewport_h)` emitted by `FastWheel` at `now`.
    /// Returns `Some(...)` only when `App` needs to react immediately (first
    /// measurement, viewport resize, tab/folder change, or crossing a thumbnail
    /// band).
    pub fn on_viewport(
        &mut self,
        tab_id: u64,
        y: f32,
        h: f32,
        watch_thumbs: bool,
        now: Instant,
    ) -> Option<(u64, f32, f32)> {
        if self.scope.is_none_or(|(id, _)| id != tab_id) {
            self.scope = Some((tab_id, 0));
            self.has_sent = false;
            self.last_sent_h = 0.0;
            self.last_sent_y = y;
        }
        self.live_y = y;

        let viewport_changed = !self.has_sent || (h - self.last_sent_h).abs() >= 1.0;
        let band_crossed = watch_thumbs && (y - self.last_sent_y).abs() >= Self::band(h);
        if viewport_changed || band_crossed {
            self.has_sent = true;
            self.last_sent_y = y;
            self.last_sent_h = h;
            self.pending = None;
            self.last_change = None;
            Some((tab_id, y, h))
        } else if (y - self.last_sent_y).abs() >= 0.5 {
            let changed = self.pending.is_none_or(|(pid, py, ph)| {
                pid != tab_id || (py - y).abs() >= 0.01 || (ph - h).abs() >= 0.01
            });
            self.pending = Some((tab_id, y, h));
            if changed || self.last_change.is_none() {
                self.last_change = Some(now);
            }
            None
        } else {
            self.pending = None;
            self.last_change = None;
            None
        }
    }

    /// Where the listing is while `App` was not told, if anywhere.
    pub fn parked(&self) -> Option<Parked> {
        self.pending.map(|(_, y, viewport_h)| Parked { from: self.last_app_y, y, viewport_h })
    }

    /// Instant at which a pending offset should be flushed if no new scroll
    /// movement arrives first.
    pub fn settle_deadline(&self) -> Option<Instant> {
        self.pending.and(self.last_change).map(|at| at + SETTLE_DELAY)
    }

    /// Checks whether a stashed scroll offset has stayed idle for `SETTLE_DELAY`.
    pub fn poll_settle(&mut self, now: Instant) -> Settle {
        let Some(deadline) = self.settle_deadline() else {
            return Settle::Idle;
        };
        if now >= deadline {
            self.flush().map_or(Settle::Idle, Settle::Flush)
        } else {
            Settle::Wait(deadline)
        }
    }

    /// Flushes any stashed scroll offset immediately (before an interaction that
    /// depends on `tab.scroll_y`, or once the settle deadline expires).
    pub fn flush(&mut self) -> Option<(u64, f32, f32)> {
        let (tab_id, y, h) = self.pending.take()?;
        self.last_change = None;
        self.has_sent = true;
        self.last_sent_y = y;
        self.last_sent_h = h;
        Some((tab_id, y, h))
    }
}

#[derive(Debug, Default)]
struct State {
    phase: Phase,
    scroll: ScrollFilter,
    /// This pane's drop rectangle (`drag_destinations`).
    drop_id: u128,
    /// A drag over the pane: where, onto what, and whether it was dropped.
    hover: Option<Hover>,
    /// The item pressed, past `dnd::THRESHOLD` dragged: its tab and its path
    /// (the listing may change under the button).
    pressed: Option<(u64, PathBuf)>,
    /// Our own drag while it lasts: where a drop onto the pane it left goes,
    /// and what it carries.
    own: Option<(Option<DropTo>, HashSet<PathBuf>)>,
}

/// What a drag over the pane is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    /// A folder item: the drop goes into it.
    Item(usize),
    /// The folder shown.
    Pane,
    /// Nothing that takes drops.
    None,
}

#[derive(Clone, Debug)]
struct Hover {
    /// Where the drag is, in the window.
    at: Point,
    hit: Hit,
    /// Where a drop here goes: found when the drag got here, never after.
    to: Option<DropTo>,
    dropped: bool,
    action: DndAction,
}

/// Drop rectangle ids of our own, far from libcosmic's (`Id::unique`, `DragId`).
pub fn next_drop_id() -> u128 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    (1u128 << 100) + u128::from(NEXT.fetch_add(1, Ordering::Relaxed))
}

#[derive(Debug, Default)]
enum Phase {
    #[default]
    Idle,
    Pending {
        origin_window: Point,
        origin_content: Point,
        started_on_child: bool,
        /// On an item's grab area: `State::pressed` is dragged, if anything.
        on_item: bool,
    },
    Active {
        origin_content: Point,
        current_content: Point,
        last_cursor: Point,
        last_emitted: Option<Rectangle>,
    },
}

pub struct Marquee<'a, M> {
    content: Element<'a, M>,
    enabled: bool,
    allow_empty_click: bool,
    scope: (u64, u64),
    scroll_y: f32,
    watch_thumbs: bool,
    sticky_top: f32,
    extract_scroll: fn(&M) -> Option<(u64, f32, f32)>,
    make_scrolled: fn(u64, f32, f32) -> M,
    on_start: Box<dyn Fn(Rectangle) -> M + 'a>,
    on_move: Box<dyn Fn(Rectangle) -> M + 'a>,
    on_auto_scroll: Box<dyn Fn(f32, Rectangle) -> M + 'a>,
    on_end: Box<dyn Fn() -> M + 'a>,
    on_cancel: Box<dyn Fn() -> M + 'a>,
    on_empty_click: Box<dyn Fn() -> M + 'a>,
    parked: Option<&'a Cell<Option<Parked>>>,
    lid: bool,
    melts: bool,
    drag: Option<FileDrag<'a, M>>,
    drop: Option<FileDrop<'a, M>>,
    on_zoom: Option<Box<dyn Fn(mouse::ScrollDelta, Point, f32) -> M + 'a>>,
    on_pinch: Option<Box<dyn Fn(mouse::PinchPhase, f32, Point, f32) -> M + 'a>>,
}

/// Dragging items out of the pane (to other apps, tabs and windows).
pub struct FileDrag<'a, M> {
    /// The window the drag starts in.
    pub window: window::Id,
    /// The item whose grab area holds a point of the scrolled content.
    pub grab: Box<dyn Fn(Point) -> Option<usize> + 'a>,
    /// The file of the item at a position.
    pub path_of: Box<dyn Fn(usize) -> Option<PathBuf> + 'a>,
    /// What dragging a file carries (built once, at the start); None if it is
    /// no longer listed.
    pub payload: Box<dyn Fn(&Path) -> Option<Payload> + 'a>,
    pub on_start: Box<dyn Fn(PathBuf) -> M + 'a>,
    pub on_end: Box<dyn Fn() -> M + 'a>,
}

/// Dropping into the pane: onto a folder item, or into the folder shown.
/// The hover is the widget's own: no message until the drop.
pub struct FileDrop<'a, M> {
    /// The folder item that takes drops at a point of the scrolled content.
    pub folder_at: Box<dyn Fn(Point) -> Option<usize> + 'a>,
    /// Where an item is, in the scrolled content.
    pub item_rect: Box<dyn Fn(usize) -> Option<Rectangle> + 'a>,
    /// Where a drop onto an item goes.
    pub target_of: Box<dyn Fn(usize) -> Option<DropTo> + 'a>,
    /// Where a drop onto the pane goes (None: the place takes no drops).
    pub pane: Option<DropTo>,
    /// The corners of an item's highlight.
    pub radius: f32,
    pub on_drop: Box<dyn Fn(DropTo, Dropped, DndAction) -> M + 'a>,
}

impl<'a, M> Marquee<'a, M> {
    /// The wheel zooms instead of scrolling: how far it turned, the pointer
    /// in the pane and the live scroll offset.
    pub fn on_zoom(mut self, on_zoom: Option<impl Fn(mouse::ScrollDelta, Point, f32) -> M + 'a>) -> Self {
        self.on_zoom = on_zoom.map(|f| Box::new(f) as _);
        self
    }

    /// Two fingers pinch on the touchpad: the change of scale, the pointer in
    /// the pane and the live scroll offset.
    /// Where the tab keeps what it scrolled and `App` was not told yet.
    pub fn parked(mut self, parked: &'a Cell<Option<Parked>>) -> Self {
        self.parked = Some(parked);
        self
    }

    /// What is scrolled goes under a lid of the page's colour, down to where it
    /// is first seen.
    pub fn lid(mut self, lid: bool) -> Self {
        self.lid = lid;
        self
    }

    /// What is scrolled goes into the page where it is first seen
    /// ([`lume_ui::shell::melt`]).
    pub fn melts(mut self, melts: bool) -> Self {
        self.melts = melts;
        self
    }

    pub fn on_pinch(mut self, on_pinch: Option<impl Fn(mouse::PinchPhase, f32, Point, f32) -> M + 'a>) -> Self {
        self.on_pinch = on_pinch.map(|f| Box::new(f) as _);
        self
    }

    pub fn file_drag(mut self, drag: Option<FileDrag<'a, M>>) -> Self {
        self.drag = drag;
        self
    }

    pub fn file_drop(mut self, drop: Option<FileDrop<'a, M>>) -> Self {
        self.drop = drop;
        self
    }
}

impl<'a, M: 'a> From<Marquee<'a, M>> for Element<'a, M> {
    fn from(m: Marquee<'a, M>) -> Self {
        Element::new(m)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn marquee<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    enabled: bool,
    allow_empty_click: bool,
    scope: (u64, u64),
    scroll_y: f32,
    watch_thumbs: bool,
    sticky_top: f32,
    extract_scroll: fn(&M) -> Option<(u64, f32, f32)>,
    make_scrolled: fn(u64, f32, f32) -> M,
    on_start: impl Fn(Rectangle) -> M + 'a,
    on_move: impl Fn(Rectangle) -> M + 'a,
    on_auto_scroll: impl Fn(f32, Rectangle) -> M + 'a,
    on_end: impl Fn() -> M + 'a,
    on_cancel: impl Fn() -> M + 'a,
    on_empty_click: impl Fn() -> M + 'a,
) -> Marquee<'a, M> {
    Marquee {
        content: content.into(),
        enabled,
        allow_empty_click,
        scope,
        scroll_y,
        watch_thumbs,
        sticky_top,
        extract_scroll,
        make_scrolled,
        on_start: Box::new(on_start),
        on_move: Box::new(on_move),
        on_auto_scroll: Box::new(on_auto_scroll),
        on_end: Box::new(on_end),
        on_cancel: Box::new(on_cancel),
        on_empty_click: Box::new(on_empty_click),
        drag: None,
        drop: None,
        on_zoom: None,
        on_pinch: None,
        parked: None,
        lid: false,
        melts: false,
    }
}

impl<M> Marquee<'_, M> {
    /// Runs the inner `FastWheel` update while intercepting `Message::Scrolled`
    /// so intermediate scroll frames do not trigger full-app `view()` rebuilds.
    #[allow(clippy::too_many_arguments)]
    fn update_child(
        &mut self,
        state: &mut State,
        child_tree: &mut Tree,
        event: &Event,
        child_layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        // A press on what is over the rows is not on the one that went under
        // it, which is not seen there. It is still one on the pane.
        let cursor = match (event, cursor.position_in(child_layout.bounds())) {
            (Event::Mouse(mouse::Event::ButtonPressed(_)), Some(at)) if at.y < self.sticky_top && crate::look::nevoa() => cursor.levitate(),
            _ => cursor,
        };
        let mut child_msgs = Vec::new();
        let mut child_shell = Shell::new(&mut child_msgs);
        self.content.as_widget_mut().update(
            child_tree,
            event,
            child_layout,
            cursor,
            renderer,
            clipboard,
            &mut child_shell,
            viewport,
        );
        let child_redraw = child_shell.redraw_request();
        let child_captured = child_shell.is_event_captured();
        let child_layout_invalid = child_shell.is_layout_invalid();
        let child_widgets_invalid = child_shell.are_widgets_invalid();
        let child_ime = std::mem::replace(child_shell.input_method_mut(), InputMethod::Disabled);
        drop(child_shell);

        shell.request_redraw_at(child_redraw);
        if child_captured {
            shell.capture_event();
        }
        if child_layout_invalid {
            shell.invalidate_layout();
        }
        if child_widgets_invalid {
            shell.invalidate_widgets();
        }
        shell.request_input_method(&child_ime);

        let mut event_now = match event {
            Event::Window(window::Event::RedrawRequested(now)) => Some(*now),
            _ => None,
        };
        for msg in child_msgs {
            if let Some((tab_id, y, h)) = (self.extract_scroll)(&msg) {
                let now = *event_now.get_or_insert_with(Instant::now);
                if state.scroll.on_viewport(tab_id, y, h, self.watch_thumbs, now).is_some() {
                    shell.publish(msg);
                }
            } else {
                shell.publish(msg);
            }
        }

        let interaction_needs_sync = matches!(
            event,
            Event::Keyboard(keyboard::Event::KeyPressed { .. })
                | Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. })
        );
        if interaction_needs_sync {
            if let Some((id, y, h)) = state.scroll.flush() {
                shell.publish((self.make_scrolled)(id, y, h));
            }
        } else if let Event::Window(window::Event::RedrawRequested(now)) = event {
            match state.scroll.poll_settle(*now) {
                Settle::Idle => {}
                Settle::Wait(deadline) => {
                    shell.request_redraw_at(window::RedrawRequest::At(deadline));
                }
                Settle::Flush((id, y, h)) => {
                    shell.publish((self.make_scrolled)(id, y, h));
                }
            }
        } else if let Some(deadline) = state.scroll.settle_deadline() {
            shell.request_redraw_at(window::RedrawRequest::At(deadline));
        }
        self.park(state);
    }
}

impl<M> Marquee<'_, M> {
    fn park(&self, state: &State) {
        if let Some(parked) = self.parked {
            parked.set(state.scroll.parked());
        }
    }

    /// Whether our own drag left the folder shown: dropped here it does
    /// nothing.
    fn from_here(&self, state: &State) -> bool {
        let here = self.drop.as_ref().and_then(|drop| drop.pane.as_ref());
        state.own.as_ref().is_some_and(|(pane, _)| pane.as_ref() == here)
    }

    /// What a drag at `at` (window coordinates) is on.
    fn hit(&self, state: &State, bounds: Rectangle, at: Point) -> Hit {
        let Some(drop) = &self.drop else {
            return Hit::None;
        };
        let rel = Point::new(at.x - bounds.x, at.y - bounds.y);
        // Under the toolbar and the list's header: not the pane's.
        if rel.y < self.sticky_top {
            return Hit::None;
        }
        let scroll_y = state.scroll.effective_y(self.scope, self.scroll_y);
        let content = Point::new(rel.x, rel.y + scroll_y);
        if let Some(pos) = (drop.folder_at)(content)
            && !state.own.as_ref().is_some_and(|(_, own)| {
                matches!((drop.target_of)(pos), Some(DropTo::Folder(path)) if own.contains(&path))
            })
        {
            return Hit::Item(pos);
        }
        if drop.pane.is_some() { Hit::Pane } else { Hit::None }
    }

    /// What a drag at `at` is on, and where a drop there goes.
    fn target(&self, state: &State, bounds: Rectangle, at: Point) -> (Hit, Option<DropTo>) {
        let hit = self.hit(state, bounds, at);
        let to = self.drop.as_ref().and_then(|drop| match hit {
            Hit::Item(pos) => (drop.target_of)(pos),
            Hit::Pane => drop.pane.clone(),
            Hit::None => None,
        });
        (hit, to)
    }

    /// The drag is at `at`. Whether what is lit changed.
    fn aim(&self, state: &mut State, bounds: Rectangle, at: Point) -> bool {
        let (mut hit, mut to) = self.target(state, bounds, at);
        if !crate::aim::at(state.drop_id, at, to.as_ref()) {
            (hit, to) = (Hit::None, None);
        }
        let was = state.hover.as_ref();
        let changed = was.is_none_or(|h| h.hit != hit || h.to != to);
        let action = was.map_or(DndAction::empty(), |h| h.action);
        state.hover = Some(Hover { at, hit, to, dropped: false, action });
        changed
    }

    /// The listing may have changed under a drag that stands still: what is
    /// no longer what it was over takes nothing until the drag moves.
    fn keep_aim(&self, state: &mut State, bounds: Rectangle) {
        let Some(at) = state.hover.as_ref().filter(|h| !h.dropped).map(|h| h.at) else { return };
        let (hit, to) = self.target(state, bounds, at);
        if let Some(h) = &mut state.hover {
            (h.hit, h.to) = if h.to == to { (hit, to) } else { (Hit::None, None) };
        }
    }

    /// A drag-and-drop event: our own drag's end, or a drag over the pane.
    /// Motion only redraws when what is under the drag changes.
    fn on_dnd(&self, state: &mut State, event: &DndEvent<wdnd::DndSurface>, bounds: Rectangle, shell: &mut Shell<'_, M>) {
        crate::aim::heard(event, Vector::ZERO);
        let my_id = state.drop_id;
        let mine = |id: &Option<u128>| *id == Some(my_id);
        match event {
            DndEvent::Source(SourceEvent::Finished | SourceEvent::Cancelled) => {
                if state.own.take().is_some()
                    && let Some(drag) = &self.drag
                {
                    shell.publish((drag.on_end)());
                }
            }
            DndEvent::Offer(id, OfferEvent::Enter { x, y, .. }) if mine(id) => {
                state.hover = None;
                self.aim(state, bounds, Point::new(*x as f32, *y as f32));
                shell.request_redraw();
                shell.capture_event();
            }
            DndEvent::Offer(id, OfferEvent::Motion { x, y }) if mine(id) => {
                if self.aim(state, bounds, Point::new(*x as f32, *y as f32)) {
                    shell.request_redraw();
                }
                shell.capture_event();
            }
            DndEvent::Offer(_, OfferEvent::Leave) => {
                if state.hover.as_ref().is_some_and(|h| !h.dropped) {
                    state.hover = None;
                    shell.request_redraw();
                }
            }
            DndEvent::Offer(id, OfferEvent::LeaveDestination) if mine(id) => {
                if state.hover.as_ref().is_some_and(|h| !h.dropped) {
                    state.hover = None;
                    shell.request_redraw();
                }
            }
            DndEvent::Offer(id, OfferEvent::SelectedAction(action)) if mine(id) => {
                if let Some(h) = &mut state.hover {
                    h.action = *action;
                }
                shell.capture_event();
            }
            DndEvent::Offer(id, OfferEvent::Drop) if mine(id) => {
                self.keep_aim(state, bounds);
                if let Some(h) = &mut state.hover {
                    h.dropped = true;
                }
                shell.capture_event();
            }
            DndEvent::Offer(id, OfferEvent::Data { data, mime_type }) if mine(id) => {
                if let Some(h) = state.hover.take()
                    && h.dropped
                    && let Some(drop) = &self.drop
                {
                    match (h.to, Dropped::try_from((data.clone(), mime_type.clone()))) {
                        (Some(target), Ok(dropped)) => shell.publish((drop.on_drop)(target, dropped, h.action)),
                        (_, Err(err)) => log::info!("drop of {mime_type} not taken: {err}"),
                        (None, _) => {}
                    }
                }
                shell.request_redraw();
                shell.capture_event();
            }
            _ => {}
        }
    }

    /// Starts dragging the item pressed (and the selection with it), if it is
    /// still here.
    fn start_drag(&self, state: &mut State, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>) {
        let Some((tab, path)) = state.pressed.take() else { return };
        let Some(drag) = self.drag.as_ref().filter(|_| tab == self.scope.0) else { return };
        let Some(Payload { paths, icon, offset }) = (drag.payload)(&path) else { return };
        cosmic::iced::advanced::clipboard::start_dnd::<cosmic::Theme, cosmic::Renderer>(
            clipboard,
            false,
            Some(DndSource::Surface(drag.window)),
            Some(IconSurface::new(icon, tree::State::None, offset)),
            Box::new(crate::dnd::DragOut::new(&paths)),
            DndAction::Copy | DndAction::Move,
        );
        crate::aim::own_starts();
        state.own = Some((self.drop.as_ref().and_then(|drop| drop.pane.clone()), paths.into_iter().collect()));
        shell.publish((drag.on_start)(path));
    }
}

pub fn rect_from_points(a: Point, b: Point) -> Rectangle {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rectangle {
        x,
        y,
        width: (a.x - b.x).abs(),
        height: (a.y - b.y).abs(),
    }
}

fn clamp_to_content(pos: Point, bounds: Rectangle, sticky_top: f32, scroll_y: f32) -> Point {
    let rel_x = (pos.x - bounds.x).clamp(0.0, bounds.width);
    let top = sticky_top.min(bounds.height);
    let rel_y = (pos.y - bounds.y).clamp(top, bounds.height);
    Point::new(rel_x, (rel_y + scroll_y).max(0.0))
}

fn edge_scroll_delta(cursor_y: f32, bounds: Rectangle, sticky_top: f32) -> f32 {
    let top_edge = bounds.y + sticky_top;
    let bot_edge = bounds.y + bounds.height;
    if cursor_y < top_edge + AUTO_SCROLL_ZONE {
        let depth = ((top_edge + AUTO_SCROLL_ZONE) - cursor_y).clamp(0.0, AUTO_SCROLL_ZONE * 2.0);
        let t = (depth / AUTO_SCROLL_ZONE).min(1.8);
        -(2.0 + t * t * (AUTO_SCROLL_MAX_STEP / 3.24)).min(AUTO_SCROLL_MAX_STEP)
    } else if cursor_y > bot_edge - AUTO_SCROLL_ZONE {
        let depth = (cursor_y - (bot_edge - AUTO_SCROLL_ZONE)).clamp(0.0, AUTO_SCROLL_ZONE * 2.0);
        let t = (depth / AUTO_SCROLL_ZONE).min(1.8);
        (2.0 + t * t * (AUTO_SCROLL_MAX_STEP / 3.24)).min(AUTO_SCROLL_MAX_STEP)
    } else {
        0.0
    }
}

fn rects_close(a: Rectangle, b: Rectangle) -> bool {
    (a.x - b.x).abs() < 0.5
        && (a.y - b.y).abs() < 0.5
        && (a.width - b.width).abs() < 0.5
        && (a.height - b.height).abs() < 0.5
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Marquee<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State { drop_id: next_drop_id(), ..State::default() })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &cosmic::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let child = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        let size = child.size();
        layout::Node::with_children(size, vec![child])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child_layout) = layout.children().next() {
            self.content.as_widget_mut().operate(
                &mut tree.children[0],
                child_layout.with_virtual_offset(layout.virtual_offset()),
                renderer,
                operation,
            );
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let Some(child_layout) = layout.children().next() else {
            return;
        };
        let child_layout = child_layout.with_virtual_offset(layout.virtual_offset());
        let bounds = layout.bounds();
        let state = tree.state.downcast_mut::<State>();
        state.scroll.sync_from_app(self.scope, self.scroll_y);
        self.park(state);

        if let Event::Mouse(mouse::Event::WheelScrolled { delta }) = event
            && let Some(on_zoom) = &self.on_zoom
            && let Some(at) = cursor.position_in(bounds)
        {
            shell.publish(on_zoom(*delta, at, state.scroll.live_y()));
            shell.capture_event();
            return;
        }

        if let Event::Mouse(mouse::Event::Pinched { delta, phase }) = event
            && let Some(on_pinch) = &self.on_pinch
            && let Some(at) = cursor.position_in(bounds)
        {
            shell.publish(on_pinch(*phase, *delta, at, state.scroll.live_y()));
            shell.capture_event();
            return;
        }

        if let Event::Dnd(dnd_event) = event {
            self.update_child(
                state,
                &mut tree.children[0],
                event,
                child_layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
            if !shell.is_event_captured() {
                self.on_dnd(state, dnd_event, bounds, shell);
            }
            return;
        }
        if matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            self.keep_aim(state, bounds);
        }
        if matches!(event, Event::Mouse(mouse::Event::ButtonPressed(_))) && crate::aim::pressed() {
            // A drag of ours that never told how it ended.
            state.own = None;
        }
        if matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(_) | mouse::Event::ButtonReleased(_)) | Event::Window(window::Event::Unfocused)
        ) {
            state.pressed = None;
        }

        if !self.enabled {
            if matches!(state.phase, Phase::Active { .. }) {
                state.phase = Phase::Idle;
                shell.publish((self.on_end)());
            } else {
                state.phase = Phase::Idle;
            }
            self.update_child(
                state,
                &mut tree.children[0],
                event,
                child_layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
            if self.allow_empty_click
                && !shell.is_event_captured()
                && matches!(event, Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)))
                && cursor.is_over(bounds)
            {
                shell.publish((self.on_empty_click)());
                shell.capture_event();
            }
            return;
        }

        match state.phase {
            Phase::Idle => {
                if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event {
                    let _ = only_stopped();
                    self.update_child(
                        state,
                        &mut tree.children[0],
                        event,
                        child_layout,
                        cursor,
                        renderer,
                        clipboard,
                        shell,
                        viewport,
                    );
                    // On its way, the list only stopped for it: no drag of
                    // what is there now, and no box.
                    if only_stopped() {
                        return;
                    }
                    let child_captured = shell.is_event_captured();
                    if let (Some(win_pos), Some(rel)) = (cursor.position(), cursor.position_in(bounds))
                        && rel.y >= self.sticky_top
                        && rel.x <= (bounds.width - SCROLLBAR_GUARD).max(0.0)
                    {
                        let origin_content = Point::new(rel.x, rel.y + state.scroll.live_y());
                        let grab = if child_captured {
                            self.drag.as_ref().and_then(|d| (d.grab)(origin_content))
                        } else {
                            None
                        };
                        state.pressed = grab
                            .and_then(|pos| (self.drag.as_ref()?.path_of)(pos))
                            .map(|path| (self.scope.0, path));
                        state.phase = Phase::Pending {
                            origin_window: win_pos,
                            origin_content,
                            started_on_child: child_captured,
                            on_item: grab.is_some(),
                        };
                    }
                    return;
                }
                self.update_child(
                    state,
                    &mut tree.children[0],
                    event,
                    child_layout,
                    cursor,
                    renderer,
                    clipboard,
                    shell,
                    viewport,
                );
            }
            Phase::Pending {
                origin_window: orig_win,
                origin_content: orig_content,
                started_on_child: on_child,
                on_item,
            } => match event {
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    let threshold = if on_item { crate::dnd::THRESHOLD } else { DRAG_THRESHOLD };
                    if let Some(pos) = cursor.position()
                        && (pos.x - orig_win.x).hypot(pos.y - orig_win.y) >= threshold
                    {
                        // Release any pressed child button without firing its on_press.
                        if on_child {
                            let synth = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
                            self.update_child(
                                state,
                                &mut tree.children[0],
                                &synth,
                                child_layout,
                                mouse::Cursor::Unavailable,
                                renderer,
                                clipboard,
                                shell,
                                viewport,
                            );
                        }
                        if let Some((id, y, h)) = state.scroll.flush() {
                            shell.publish((self.make_scrolled)(id, y, h));
                        }
                        if on_item {
                            // On an item: it is dragged, never a selection box.
                            state.phase = Phase::Idle;
                            self.start_drag(state, clipboard, shell);
                            shell.capture_event();
                            shell.request_redraw();
                            return;
                        }
                        let cur = clamp_to_content(pos, bounds, self.sticky_top, state.scroll.live_y());
                        let rect = rect_from_points(orig_content, cur);
                        state.phase = Phase::Active {
                            origin_content: orig_content,
                            current_content: cur,
                            last_cursor: pos,
                            last_emitted: Some(rect),
                        };
                        shell.publish((self.on_start)(rect));
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    }
                    self.update_child(
                        state,
                        &mut tree.children[0],
                        event,
                        child_layout,
                        cursor,
                        renderer,
                        clipboard,
                        shell,
                        viewport,
                    );
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                    state.phase = Phase::Idle;
                    self.update_child(
                        state,
                        &mut tree.children[0],
                        event,
                        child_layout,
                        cursor,
                        renderer,
                        clipboard,
                        shell,
                        viewport,
                    );
                    if !on_child && !shell.is_event_captured() {
                        shell.publish((self.on_empty_click)());
                        shell.capture_event();
                    }
                }
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))
                | Event::Window(window::Event::Unfocused) => {
                    state.phase = Phase::Idle;
                    self.update_child(
                        state,
                        &mut tree.children[0],
                        event,
                        child_layout,
                        cursor,
                        renderer,
                        clipboard,
                        shell,
                        viewport,
                    );
                }
                _ => {
                    self.update_child(
                        state,
                        &mut tree.children[0],
                        event,
                        child_layout,
                        cursor,
                        renderer,
                        clipboard,
                        shell,
                        viewport,
                    );
                }
            },
            Phase::Active {
                origin_content,
                mut current_content,
                mut last_cursor,
                mut last_emitted,
            } => {
                match event {
                    Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                        if let Some(pos) = cursor.position() {
                            last_cursor = pos;
                            current_content =
                                clamp_to_content(pos, bounds, self.sticky_top, state.scroll.live_y());
                            let rect = rect_from_points(origin_content, current_content);
                            if last_emitted.is_none_or(|prev| !rects_close(prev, rect)) {
                                last_emitted = Some(rect);
                                shell.publish((self.on_move)(rect));
                            }
                            shell.capture_event();
                            shell.request_redraw();
                        }
                    }
                    Event::Mouse(mouse::Event::WheelScrolled { .. }) => {
                        self.update_child(
                            state,
                            &mut tree.children[0],
                            event,
                            child_layout,
                            cursor,
                            renderer,
                            clipboard,
                            shell,
                            viewport,
                        );
                        current_content = clamp_to_content(
                            last_cursor,
                            bounds,
                            self.sticky_top,
                            state.scroll.live_y(),
                        );
                        let rect = rect_from_points(origin_content, current_content);
                        if last_emitted.is_none_or(|prev| !rects_close(prev, rect)) {
                            last_emitted = Some(rect);
                            shell.publish((self.on_move)(rect));
                        }
                        shell.request_redraw();
                    }
                    Event::Window(window::Event::RedrawRequested(_)) => {
                        self.update_child(
                            state,
                            &mut tree.children[0],
                            event,
                            child_layout,
                            mouse::Cursor::Unavailable,
                            renderer,
                            clipboard,
                            shell,
                            viewport,
                        );
                        let delta = edge_scroll_delta(last_cursor.y, bounds, self.sticky_top);
                        if delta.abs() > 0.01 {
                            if let Some((id, y, h)) = state.scroll.flush() {
                                shell.publish((self.make_scrolled)(id, y, h));
                            }
                            let next_scroll = (state.scroll.live_y() + delta).max(0.0);
                            current_content = clamp_to_content(
                                last_cursor,
                                bounds,
                                self.sticky_top,
                                next_scroll,
                            );
                            let rect = rect_from_points(origin_content, current_content);
                            last_emitted = Some(rect);
                            shell.publish((self.on_auto_scroll)(delta, rect));
                            shell.request_redraw();
                        } else {
                            // Keep the selection box synced as smooth scrolling advances.
                            let updated = clamp_to_content(
                                last_cursor,
                                bounds,
                                self.sticky_top,
                                state.scroll.live_y(),
                            );
                            if (updated.y - current_content.y).abs() >= 0.5 {
                                current_content = updated;
                                let rect = rect_from_points(origin_content, current_content);
                                last_emitted = Some(rect);
                                shell.publish((self.on_move)(rect));
                            }
                        }
                    }
                    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                    | Event::Window(window::Event::Unfocused) => {
                        state.phase = Phase::Idle;
                        if let Some((id, y, h)) = state.scroll.flush() {
                            shell.publish((self.make_scrolled)(id, y, h));
                        }
                        shell.publish((self.on_end)());
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    }
                    Event::Keyboard(keyboard::Event::KeyPressed {
                        key: Key::Named(Named::Escape),
                        ..
                    }) => {
                        state.phase = Phase::Idle;
                        if let Some((id, y, h)) = state.scroll.flush() {
                            shell.publish((self.make_scrolled)(id, y, h));
                        }
                        shell.publish((self.on_cancel)());
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    }
                    _ => {
                        self.update_child(
                            state,
                            &mut tree.children[0],
                            event,
                            child_layout,
                            mouse::Cursor::Unavailable,
                            renderer,
                            clipboard,
                            shell,
                            viewport,
                        );
                    }
                }
                state.phase = Phase::Active {
                    origin_content,
                    current_content,
                    last_cursor,
                    last_emitted,
                };
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        if matches!(state.phase, Phase::Active { .. }) {
            return mouse::Interaction::Idle;
        }
        let Some(child_layout) = layout.children().next() else {
            return mouse::Interaction::None;
        };
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            child_layout.with_virtual_offset(layout.virtual_offset()),
            cursor,
            viewport,
            renderer,
        )
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        // Its own click only lets the selection go, or begins a box of one.
        let Some(at) = layout.children().next().map(|at| at.with_virtual_offset(layout.virtual_offset())) else {
            return cosmic::iced_accessibility::A11yTree::unsaid();
        };
        self.content.as_widget().a11y_nodes(at, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        // It keeps every press that nothing in it took.
        let _ = tree;
        let b = layout.bounds();
        let taken = cosmic::iced_accessibility::Cover::Taken;
        out.push(cosmic::iced_accessibility::Over::new(b.x, b.y, b.width, b.height, taken));
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let Some(child_layout) = layout.children().next() else {
            return;
        };
        let state = tree.state.downcast_ref::<State>();
        let active = matches!(state.phase, Phase::Active { .. });
        let child_cursor = if active { mouse::Cursor::Unavailable } else { cursor };
        let hover = state.hover.as_ref().filter(|h| !h.dropped).map(|h| h.hit);

        // The folder a drag is over: a tint under its row or cell.
        if let (Some(Hit::Item(pos)), Some(drop)) = (hover, &self.drop)
            && let Some(rect) = (drop.item_rect)(pos)
        {
            let bounds = layout.bounds();
            let scroll_y = state.scroll.effective_y(self.scope, self.scroll_y);
            let rect = crate::dnd::on_screen(rect, bounds, scroll_y);
            let below = Rectangle {
                y: bounds.y + self.sticky_top,
                height: (bounds.height - self.sticky_top).max(0.0),
                ..bounds
            };
            if let Some(clip) = below.intersection(viewport)
                && rect.intersects(&clip)
            {
                let mut accent: Color = theme.cosmic().accent_color().into();
                let mut fill = crate::view::drop_fill(theme);
                accent.a = 0.9;
                let mut border = Border { color: accent, width: 1.5, radius: drop.radius.into() };
                if crate::look::nevoa() {
                    border = crate::look::object(false, true, false).border;
                    fill = crate::look::palette().control.chosen;
                }
                renderer.with_layer(clip, |renderer| {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: rect,
                            border,
                            ..renderer::Quad::default()
                        },
                        Background::Color(fill),
                    );
                });
            }
        }

        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            child_layout.with_virtual_offset(layout.virtual_offset()),
            child_cursor,
            viewport,
        );

        let bounds = layout.bounds();
        let bg = crate::view::content_bg(theme);
        if self.lid {
            melt::cover(renderer, Rectangle { height: self.sticky_top, ..bounds }, self.sticky_top + 1.0, Background::Color(bg), viewport);
        }
        if self.melts {
            let rows = Rectangle { y: bounds.y + self.sticky_top, height: (bounds.height - self.sticky_top).max(0.0), ..bounds };
            melt::draw(renderer, rows, state.scroll.effective_y(self.scope, self.scroll_y), bg, viewport);
        }

        // A drop into the folder shown (not one of ours from it): a ring
        // inside the pane.
        if hover == Some(Hit::Pane) && !self.from_here(state) {
            let bounds = layout.bounds();
            let ring = Rectangle {
                x: bounds.x + 3.0,
                y: bounds.y + self.sticky_top + 3.0,
                width: (bounds.width - 6.0).max(0.0),
                height: (bounds.height - self.sticky_top - 6.0).max(0.0),
            };
            if let Some(clip) = bounds.intersection(viewport) {
                let mut accent: Color = theme.cosmic().accent_color().into();
                accent.a = 0.85;
                let mut border = Border { color: accent, width: 2.0, radius: 10.0.into() };
                if crate::look::nevoa() {
                    border = crate::look::object(false, true, false).border;
                }
                renderer.with_layer(clip, |renderer| {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: ring,
                            border,
                            ..renderer::Quad::default()
                        },
                        Background::Color(Color::TRANSPARENT),
                    );
                });
            }
        }

        if let Phase::Active {
            origin_content,
            current_content,
            ..
        } = state.phase
        {
            let bounds = layout.bounds();
            let clip_rect = Rectangle {
                x: bounds.x,
                y: bounds.y + self.sticky_top,
                width: bounds.width,
                height: (bounds.height - self.sticky_top).max(0.0),
            };
            let Some(clip) = clip_rect.intersection(viewport) else {
                return;
            };
            let content_rect = rect_from_points(origin_content, current_content);
            let scroll_y = state.scroll.effective_y(self.scope, self.scroll_y);
            let screen_rect = Rectangle {
                x: bounds.x + content_rect.x,
                y: bounds.y + content_rect.y - scroll_y,
                width: content_rect.width.max(1.0),
                height: content_rect.height.max(1.0),
            };
            if let Some(draw_rect) = screen_rect.intersection(&clip)
                && draw_rect.width >= 1.0
                && draw_rect.height >= 1.0
            {
                let mut accent: Color = theme.cosmic().accent_color().into();
                let dark = theme.cosmic().is_dark;
                let mut fill = Color { a: if dark { 0.16 } else { 0.14 }, ..accent };
                accent.a = if dark { 0.68 } else { 0.56 };
                let mut border = Border { color: accent, width: 1.0, radius: 4.0.into() };
                if crate::look::nevoa() {
                    border = crate::look::object(false, true, false).border;
                    fill = crate::look::palette().control.chosen;
                }
                renderer.with_layer(clip, |renderer| {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: draw_rect,
                            border,
                            ..renderer::Quad::default()
                        },
                        Background::Color(fill),
                    );
                });
            }
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let child_layout = layout.children().next()?;
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            child_layout.with_virtual_offset(layout.virtual_offset()),
            renderer,
            viewport,
            translation,
        )
    }

    fn drag_destinations(
        &self,
        state: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut DndDestinationRectangles,
    ) {
        if self.drop.is_some() {
            // From under the toolbar and the list's header that sit over the
            // pane's top (the search field, the column titles are not it).
            let b = layout.bounds();
            let top = self.sticky_top.clamp(0.0, b.height);
            dnd_rectangles.push(DndDestinationRectangle {
                id: state.state.downcast_ref::<State>().drop_id,
                rectangle: wdnd::Rectangle {
                    x: f64::from(b.x),
                    y: f64::from(b.y + top),
                    width: f64::from(b.width),
                    height: f64::from(b.height - top),
                },
                mime_types: Dropped::allowed().iter().cloned().map(Cow::Owned).collect(),
                actions: DndAction::Copy | DndAction::Move,
                preferred: DndAction::Move,
            });
        }
        if let Some(child_layout) = layout.children().next() {
            self.content.as_widget().drag_destinations(
                &state.children[0],
                child_layout.with_virtual_offset(layout.virtual_offset()),
                renderer,
                dnd_rectangles,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_from_points_normalizes_any_drag_direction() {
        let r = rect_from_points(Point::new(120.0, 200.0), Point::new(40.0, 60.0));
        assert_eq!(r, Rectangle { x: 40.0, y: 60.0, width: 80.0, height: 140.0 });
    }

    #[test]
    fn edge_scroll_only_triggers_inside_edge_zones() {
        let bounds = Rectangle { x: 0.0, y: 0.0, width: 800.0, height: 600.0 };
        assert_eq!(edge_scroll_delta(300.0, bounds, 76.0), 0.0);
        assert!(edge_scroll_delta(80.0, bounds, 76.0) < 0.0);
        assert!(edge_scroll_delta(590.0, bounds, 76.0) > 0.0);
    }

    #[test]
    fn scroll_filter_suppresses_intermediate_steps_without_thumbs_and_flushes_on_settle() {
        let mut f = ScrollFilter::default();
        let t0 = Instant::now();
        f.sync_from_app((1, 1), 0.0);

        // Initial measurement passes through so viewport_h is learned.
        assert_eq!(f.on_viewport(1, 0.0, 600.0, false, t0), Some((1, 0.0, 600.0)));
        assert_eq!(f.poll_settle(t0 + Duration::from_millis(16)), Settle::Idle);

        // 100 smooth scroll steps without thumbnail-capable items emit 0 messages
        // while keeping live_y exact for marquee selection.
        let mut emitted = 0usize;
        let mut now = t0;
        for step in 1..=100 {
            now += Duration::from_millis(16);
            let y = step as f32 * 18.0;
            if f.on_viewport(1, y, 600.0, false, now).is_some() {
                emitted += 1;
            }
            assert_eq!(f.live_y(), y);
            assert_eq!(f.poll_settle(now + Duration::from_millis(8)), Settle::Wait(now + SETTLE_DELAY));
        }
        assert_eq!(emitted, 0, "intermediate scroll frames must not trigger app rebuilds");

        // Still waiting just before SETTLE_DELAY; flushes exactly once at deadline.
        assert_eq!(
            f.poll_settle(now + SETTLE_DELAY - Duration::from_millis(1)),
            Settle::Wait(now + SETTLE_DELAY)
        );
        assert_eq!(f.poll_settle(now + SETTLE_DELAY), Settle::Flush((1, 1800.0, 600.0)));
        assert_eq!(f.poll_settle(now + SETTLE_DELAY + Duration::from_millis(16)), Settle::Idle);
    }

    #[test]
    fn scroll_filter_emits_only_on_band_crossings_with_thumbs() {
        let mut f = ScrollFilter::default();
        let t0 = Instant::now();
        f.sync_from_app((1, 1), 0.0);
        assert_eq!(f.on_viewport(1, 0.0, 600.0, true, t0), Some((1, 0.0, 600.0)));

        let band = ScrollFilter::band(600.0); // 210.0 px
        let mut emitted = Vec::new();
        let mut now = t0;
        for step in 1..=100 {
            now += Duration::from_millis(16);
            let y = step as f32 * 15.0; // 1500 px total
            if let Some(ev) = f.on_viewport(1, y, 600.0, true, now) {
                emitted.push(ev.1);
            }
        }
        // ~1500 / 210 = 7 band crossings instead of 100 rebuilds.
        assert!(emitted.len() <= 8, "expected band-throttled emissions, got {}", emitted.len());
        assert!(emitted.len() >= 6, "expected periodic thumbnail bands, got {}", emitted.len());
        for pair in emitted.windows(2) {
            assert!(pair[1] - pair[0] >= band, "emissions closer than band ({band})");
        }
        assert_eq!(f.poll_settle(now + SETTLE_DELAY), Settle::Flush((1, 1500.0, 600.0)));
    }

    #[test]
    fn scroll_filter_handles_resize_tab_switch_and_external_scroll() {
        let mut f = ScrollFilter::default();
        let t0 = Instant::now();
        f.sync_from_app((1, 1), 0.0);
        assert_eq!(f.on_viewport(1, 0.0, 600.0, false, t0), Some((1, 0.0, 600.0)));
        assert_eq!(f.on_viewport(1, 500.0, 600.0, false, t0 + Duration::from_millis(16)), None);

        // Stale app_scroll_y (0.0) during an unrelated view() must not clobber live_y.
        f.sync_from_app((1, 1), 0.0);
        assert_eq!(f.live_y(), 500.0);
        assert_eq!(f.effective_y((1, 1), 0.0), 500.0);

        // Viewport resize emits immediately, and a follow-up event in the same
        // batch (before App::view() echoes 500.0) must not reset live_y to 0.0.
        assert_eq!(
            f.on_viewport(1, 500.0, 720.0, false, t0 + Duration::from_millis(32)),
            Some((1, 500.0, 720.0))
        );
        f.sync_from_app((1, 1), 0.0);
        assert_eq!(f.live_y(), 500.0);
        assert_eq!(f.effective_y((1, 1), 0.0), 500.0);

        // Once App echoes 500.0 after advancing live_y further, live_y stays ahead.
        assert_eq!(f.on_viewport(1, 560.0, 720.0, false, t0 + Duration::from_millis(48)), None);
        f.sync_from_app((1, 1), 500.0);
        assert_eq!(f.live_y(), 560.0);

        // External scroll (keyboard reveal / zoom) updates live_y immediately.
        f.sync_from_app((1, 1), 120.0);
        assert_eq!(f.live_y(), 120.0);
        assert_eq!(f.flush(), None);

        // Folder navigation (scan_gen bump) resets tracking even in the same tab.
        f.sync_from_app((1, 2), 0.0);
        assert_eq!(f.live_y(), 0.0);
        assert_eq!(
            f.on_viewport(1, 0.0, 720.0, false, t0 + Duration::from_millis(64)),
            Some((1, 0.0, 720.0))
        );

        // Switching tabs resets tracking and reports the new tab's viewport.
        f.sync_from_app((2, 1), 0.0);
        assert_eq!(f.live_y(), 0.0);
        assert_eq!(
            f.on_viewport(2, 0.0, 720.0, false, t0 + Duration::from_millis(80)),
            Some((2, 0.0, 720.0))
        );
    }

    #[test]
    fn a_pinch_reaches_the_app_unless_the_pane_is_locked() {
        use cosmic::iced::core::clipboard;
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        #[derive(Clone, Debug, PartialEq)]
        enum Msg {
            Pinch(f32, Point),
            Other,
        }
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let mut pinch = |locked: bool, x: f32| {
            let empty = cosmic::widget::Space::new().width(Length::Fill).height(Length::Fill);
            let pane: Element<'static, Msg> = marquee(
                empty, false, false, (1, 1), 0.0, false, 0.0,
                |_| None, |_, _, _| Msg::Other, |_| Msg::Other, |_| Msg::Other, |_, _| Msg::Other,
                || Msg::Other, || Msg::Other, || Msg::Other,
            )
            .on_pinch((!locked).then_some(|_, delta, at, _| Msg::Pinch(delta, at)))
            .into();
            let mut ui = UserInterface::build(pane, Size::new(800.0, 600.0), Cache::default(), &mut renderer);
            let mut msgs = Vec::new();
            let event = Event::Mouse(mouse::Event::Pinched { delta: 0.1, phase: mouse::PinchPhase::Moved });
            let cursor = mouse::Cursor::Available(Point::new(x, 30.0));
            let _ = ui.update(&[event], cursor, &mut renderer, &mut clipboard::Null, &mut msgs);
            msgs
        };
        assert_eq!(pinch(false, 40.0), [Msg::Pinch(0.1, Point::new(40.0, 30.0))]);
        assert_eq!(pinch(true, 40.0), []);
        assert_eq!(pinch(false, 900.0), []);
    }

    #[test]
    fn thirty_pixel_deltas_one_per_frame_emit_one_scrolled_at_end() {
        use cosmic::iced::core::clipboard;
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::runtime::user_interface::{Cache, State as UiState, UserInterface};
        use cosmic::widget;

        #[derive(Clone, Debug)]
        enum Msg {
            Scrolled(u64, f32, f32),
            Other,
        }

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let size = Size::new(800.0, 600.0);
        let cursor = mouse::Cursor::Available(Point::new(400.0, 300.0));

        let build_view = |scroll_y: f32| -> Element<'static, Msg> {
            let content = widget::Space::new().width(Length::Fill).height(Length::Fixed(5000.0));
            let fw = lume_ui::shell::fast_wheel::fast_wheel(content)
                .animations(false)
                .on_scroll(|v| Msg::Scrolled(1, v.absolute_offset().y, v.bounds().height))
                .width(Length::Fill)
                .height(Length::Fill);
            marquee(
                fw,
                true,
                true,
                (1, 1),
                scroll_y,
                false,
                0.0,
                |m| match *m {
                    Msg::Scrolled(id, y, h) => Some((id, y, h)),
                    Msg::Other => None,
                },
                Msg::Scrolled,
                |_| Msg::Other,
                |_| Msg::Other,
                |_, _| Msg::Other,
                || Msg::Other,
                || Msg::Other,
                || Msg::Other,
            )
            .into()
        };

        let mut app_scroll_y = 0.0f32;
        let mut cache = Cache::default();
        let mut send = |app_y: &mut f32, event: Event| -> (Vec<(u64, f32, f32)>, window::RedrawRequest) {
            let mut ui = UserInterface::build(build_view(*app_y), size, std::mem::take(&mut cache), &mut renderer);
            let mut msgs = Vec::new();
            let (ui_state, _) = ui.update(&[event], cursor, &mut renderer, &mut clipboard::Null, &mut msgs);
            cache = ui.into_cache();
            let mut scrolled = Vec::new();
            for m in msgs {
                if let Msg::Scrolled(id, y, h) = m {
                    *app_y = y;
                    scrolled.push((id, y, h));
                }
            }
            let redraw = match ui_state {
                UiState::Updated { redraw_request, .. } => redraw_request,
                UiState::Outdated => window::RedrawRequest::NextFrame,
            };
            (scrolled, redraw)
        };

        // Initial frame reports the viewport height once.
        let (init, _) = send(&mut app_scroll_y, Event::Window(window::Event::RedrawRequested(Instant::now())));
        assert_eq!(init.len(), 1);
        assert_eq!(init[0].2, 600.0);

        // 30 touchpad Pixel deltas (one per frame, each followed by a RedrawRequested
        // with no glide animation) must emit 0 Scrolled messages mid-gesture.
        let mut during = Vec::new();
        let mut last_redraw = window::RedrawRequest::Wait;
        for _ in 0..30 {
            let (s1, _) = send(
                &mut app_scroll_y,
                Event::Mouse(mouse::Event::WheelScrolled {
                    delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -12.0 },
                }),
            );
            during.extend(s1);
            let (s2, redraw) = send(
                &mut app_scroll_y,
                Event::Window(window::Event::RedrawRequested(Instant::now() + Duration::from_millis(8))),
            );
            during.extend(s2);
            last_redraw = redraw;
        }
        assert!(during.is_empty(), "expected 0 Scrolled during 30 Pixel deltas, got {during:?}");
        assert!(
            matches!(last_redraw, window::RedrawRequest::At(_)),
            "expected deferred settle wakeup, got {last_redraw:?}"
        );

        // Release event (R6: ScrollDelta::Pixels { 0, 0 }) also stays calm until settle.
        let (rel, _) = send(
            &mut app_scroll_y,
            Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Pixels { x: 0.0, y: 0.0 },
            }),
        );
        assert!(rel.is_empty());

        // Once SETTLE_DELAY passes with no new movement, exactly 1 Scrolled flushes.
        let (settled, _) = send(
            &mut app_scroll_y,
            Event::Window(window::Event::RedrawRequested(
                Instant::now() + SETTLE_DELAY + Duration::from_millis(5),
            )),
        );
        assert_eq!(settled.len(), 1, "expected exactly 1 Scrolled after settle, got {settled:?}");
        let expected_y = 30.0 * 12.0 * lume_ui::scroll::PAD_GAIN;
        assert!(
            (settled[0].1 - expected_y).abs() < 1.0,
            "expected final offset ~{expected_y} after 30 Pixel deltas, got {}",
            settled[0].1
        );

        // Subsequent idle frame emits nothing more.
        let (after, _) = send(
            &mut app_scroll_y,
            Event::Window(window::Event::RedrawRequested(
                Instant::now() + SETTLE_DELAY + Duration::from_millis(40),
            )),
        );
        assert!(after.is_empty());
    }

    mod dnd_tests {
        use super::super::*;
        use crate::dnd::{DropTo, Payload};
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::runtime::user_interface::{Cache, State as UiState, UserInterface};
        use cosmic::widget;
        use std::cell::RefCell;
        use std::path::PathBuf;
        use std::rc::Rc;

        #[derive(Clone, Debug, PartialEq)]
        enum Msg {
            Click,
            MarqueeStart,
            DragStart(PathBuf),
            DragEnd,
            Drop(DropTo, Vec<PathBuf>, DndAction),
            Other,
        }

        /// Records the drags started.
        #[derive(Default)]
        struct Board {
            started: Rc<RefCell<Vec<(Vec<String>, Option<Vec<u8>>, DndAction)>>>,
        }

        impl Clipboard for Board {
            fn read(&self, _: cosmic::iced::advanced::clipboard::Kind) -> Option<String> {
                None
            }
            fn write(&mut self, _: cosmic::iced::advanced::clipboard::Kind, _: String) {}
            fn start_dnd(
                &mut self,
                _internal: bool,
                _source: Option<DndSource>,
                _icon: Option<cosmic::iced::advanced::clipboard::DynIconSurface>,
                content: Box<dyn cosmic::iced::clipboard::mime::AsMimeTypes + Send + 'static>,
                actions: DndAction,
            ) {
                let mimes = content.available().to_vec();
                let uris = content.as_bytes("text/uri-list").map(|b| b.into_owned());
                self.started.borrow_mut().push((mimes, uris, actions));
            }
        }

        std::thread_local! {
            /// The folder at the item's place, and how often it was lit.
            static FOLDER: RefCell<&'static str> = const { RefCell::new("/d/sub") };
            static LIT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }

        /// An item at (0, 0, 100, 50): a button (it takes the press); the
        /// rest is empty. The pane is the folder `/d`, the item `/d/sub`.
        /// `sticky`: the toolbar's height over the pane's top.
        fn view(sticky: f32) -> Element<'static, Msg> {
            let item = widget::button::custom(widget::Space::new().width(100.0).height(50.0))
                .padding(0)
                .on_press(Msg::Click);
            let content = widget::container(widget::column::with_capacity(1).push(item))
                .width(Length::Fill)
                .height(Length::Fill);
            let on_item = |p: Point| (p.x < 100.0 && p.y < 50.0).then_some(0usize);
            marquee(
                content,
                true,
                true,
                (1, 1),
                0.0,
                false,
                sticky,
                |_| None,
                |_, _, _| Msg::Other,
                |_| Msg::MarqueeStart,
                |_| Msg::Other,
                |_, _| Msg::Other,
                || Msg::Other,
                || Msg::Other,
                || Msg::Other,
            )
            .file_drag(Some(FileDrag {
                window: window::Id::unique(),
                grab: Box::new(on_item),
                path_of: Box::new(|_| Some(PathBuf::from("/d/sub"))),
                payload: Box::new(|path| {
                    Some(Payload {
                        paths: vec![path.to_path_buf()],
                        icon: widget::Space::new().width(10.0).height(10.0).into(),
                        offset: Vector::ZERO,
                    })
                }),
                on_start: Box::new(Msg::DragStart),
                on_end: Box::new(|| Msg::DragEnd),
            }))
            .file_drop(Some(FileDrop {
                folder_at: Box::new(on_item),
                item_rect: Box::new(|_| {
                    LIT.set(LIT.get() + 1);
                    Some(Rectangle::new(Point::ORIGIN, Size::new(100.0, 50.0)))
                }),
                target_of: Box::new(|_| Some(DropTo::Folder(FOLDER.with_borrow(|f| PathBuf::from(*f))))),
                pane: Some(DropTo::Folder(PathBuf::from("/d"))),
                radius: 9.0,
                on_drop: Box::new(|to, dropped, action| Msg::Drop(to, dropped.paths, action)),
            }))
            .into()
        }

        struct Harness {
            renderer: cosmic::Renderer,
            cache: Cache,
            board: Board,
            sticky: f32,
        }

        impl Harness {
            fn new() -> Self {
                Self::with_sticky(0.0)
            }

            fn with_sticky(sticky: f32) -> Self {
                let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
                let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
                Self { renderer, cache: Cache::default(), board: Board::default(), sticky }
            }

            fn ui(&mut self) -> UserInterface<'static, Msg, cosmic::Theme, cosmic::Renderer> {
                UserInterface::build(view(self.sticky), Size::new(800.0, 600.0), std::mem::take(&mut self.cache), &mut self.renderer)
            }

            /// The pane's drop rectangle id.
            fn drop_id(&mut self) -> u128 {
                let ui = self.ui();
                let rects = ui.dnd_rectangles(0, &self.renderer).into_rectangles();
                self.cache = ui.into_cache();
                assert_eq!(rects.len(), 1);
                let r = &rects[0].rectangle;
                assert_eq!((r.y, r.width, r.height), (f64::from(self.sticky), 800.0, 600.0 - f64::from(self.sticky)));
                assert!(rects[0].mime_types.iter().any(|m| m == "text/uri-list"));
                rects[0].id
            }

            /// Whether a frame drawn now lights the item.
            fn lit(&mut self) -> bool {
                self.send(Point::ORIGIN, Event::Window(window::Event::RedrawRequested(Instant::now())));
                let before = LIT.get();
                let mut ui = self.ui();
                let theme = cosmic::theme::active();
                let style = renderer::Style {
                    icon_color: Color::WHITE,
                    text_color: Color::WHITE,
                    scale_factor: 1.0,
                };
                ui.draw(&mut self.renderer, &theme, &style, mouse::Cursor::Unavailable);
                self.cache = ui.into_cache();
                LIT.get() > before
            }

            fn send(&mut self, at: Point, event: Event) -> (Vec<Msg>, bool) {
                let mut ui = self.ui();
                let mut msgs = Vec::new();
                let (state, _) = ui.update(&[event], mouse::Cursor::Available(at), &mut self.renderer, &mut self.board, &mut msgs);
                self.cache = ui.into_cache();
                let redraw = match state {
                    UiState::Updated { redraw_request, .. } => redraw_request != window::RedrawRequest::Wait,
                    UiState::Outdated => true,
                };
                (msgs, redraw)
            }
        }

        fn offer(id: u128, ev: OfferEvent<wdnd::DndSurface>) -> Event {
            Event::Dnd(DndEvent::Offer(Some(id), ev))
        }

        fn motion(id: u128, x: f64, y: f64) -> Event {
            offer(id, OfferEvent::Motion { x, y })
        }

        #[test]
        fn a_drag_over_the_pane_sends_nothing_until_the_drop() {
            let mut h = Harness::new();
            let id = h.drop_id();
            let o = Point::ORIGIN;
            // Onto the folder item: a redraw for its highlight, no message.
            assert_eq!(h.send(o, motion(id, 10.0, 10.0)), (vec![], true));
            // Moving on the same item: nothing at all.
            for k in 0..20 {
                let x = 11.0 + f64::from(k) * 4.0;
                assert_eq!(h.send(o, motion(id, x.min(99.0), 20.0)), (vec![], false));
            }
            // Onto the folder shown: one redraw.
            assert_eq!(h.send(o, motion(id, 400.0, 300.0)), (vec![], true));
            assert_eq!(h.send(o, motion(id, 420.0, 310.0)), (vec![], false));
            h.send(o, offer(id, OfferEvent::SelectedAction(DndAction::Move)));
            h.send(o, offer(id, OfferEvent::Drop));
            let data = b"file:///x/a\r\nfile:///x/b\r\n".to_vec();
            let (msgs, _) = h.send(o, offer(id, OfferEvent::Data { data, mime_type: "text/uri-list".into() }));
            let paths = vec![PathBuf::from("/x/a"), PathBuf::from("/x/b")];
            assert_eq!(msgs, [Msg::Drop(DropTo::Folder("/d".into()), paths.clone(), DndAction::Move)]);

            // Into the folder item, with Copy.
            h.send(o, motion(id, 50.0, 25.0));
            h.send(o, offer(id, OfferEvent::SelectedAction(DndAction::Copy)));
            h.send(o, offer(id, OfferEvent::Drop));
            let data = b"file:///x/a\nfile:///x/b\n".to_vec();
            let (msgs, _) = h.send(o, offer(id, OfferEvent::Data { data, mime_type: "text/uri-list".into() }));
            assert_eq!(msgs, [Msg::Drop(DropTo::Folder("/d/sub".into()), paths, DndAction::Copy)]);

            // Left before the drop: its data (if any came) is not taken.
            h.send(o, motion(id, 400.0, 300.0));
            assert_eq!(h.send(o, Event::Dnd(DndEvent::Offer(None, OfferEvent::Leave))), (vec![], true));
            let data = b"file:///x/a\n".to_vec();
            let (msgs, _) = h.send(o, offer(id, OfferEvent::Data { data, mime_type: "text/uri-list".into() }));
            assert!(msgs.is_empty());

            // Another destination's events are not ours.
            let (msgs, redraw) = h.send(o, motion(id + 1, 10.0, 10.0));
            assert!(msgs.is_empty() && !redraw);
        }

        /// Another folder comes under a drag that stands still: the light goes
        /// out, as a drop there does nothing, until the drag moves.
        #[test]
        fn the_light_goes_out_when_the_folder_changes_under_a_still_drag() {
            let mut h = Harness::new();
            let id = h.drop_id();
            let o = Point::ORIGIN;
            assert!(!h.lit());
            h.send(o, motion(id, 10.0, 10.0));
            assert!(h.lit() && h.lit());
            FOLDER.set("/d/other");
            assert!(!h.lit());
            assert_eq!(h.send(o, motion(id, 11.0, 10.0)), (vec![], true));
            assert!(h.lit());
        }

        /// The toolbar and the list's header over the pane's top are not
        /// where files go: the pane's target starts under them.
        #[test]
        fn nothing_drops_under_the_toolbar() {
            let mut h = Harness::with_sticky(60.0);
            let id = h.drop_id();
            let o = Point::ORIGIN;
            // Over the item, under the toolbar: not lit, not taken.
            assert_eq!(h.send(o, motion(id, 50.0, 20.0)), (vec![], true));
            h.send(o, offer(id, OfferEvent::SelectedAction(DndAction::Move)));
            h.send(o, offer(id, OfferEvent::Drop));
            let data = b"file:///x/a\n".to_vec();
            let (msgs, _) = h.send(o, offer(id, OfferEvent::Data { data, mime_type: "text/uri-list".into() }));
            assert!(msgs.is_empty(), "{msgs:?}");
            // Under it, the pane.
            h.send(o, motion(id, 400.0, 300.0));
            h.send(o, offer(id, OfferEvent::SelectedAction(DndAction::Move)));
            h.send(o, offer(id, OfferEvent::Drop));
            let data = b"file:///x/a\n".to_vec();
            let (msgs, _) = h.send(o, offer(id, OfferEvent::Data { data, mime_type: "text/uri-list".into() }));
            assert_eq!(msgs, [Msg::Drop(DropTo::Folder("/d".into()), vec![PathBuf::from("/x/a")], DndAction::Move)]);
        }

        fn press() -> Event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
        }

        fn release() -> Event {
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
        }

        fn moved(p: Point) -> Event {
            Event::Mouse(mouse::Event::CursorMoved { position: p })
        }

        #[test]
        fn a_press_on_an_item_drags_it_and_elsewhere_draws_a_box() {
            let mut h = Harness::new();
            let at = Point::new(10.0, 10.0);
            h.send(at, press());
            // Under the threshold: still a click.
            let p = Point::new(15.0, 10.0);
            assert!(h.send(p, moved(p)).0.is_empty());
            assert!(h.board.started.borrow().is_empty());
            // Past it: the item is dragged, no selection box, no click.
            let p = Point::new(17.0, 10.0);
            assert_eq!(h.send(p, moved(p)).0, [Msg::DragStart("/d/sub".into())]);
            {
                let started = h.board.started.borrow();
                assert_eq!(started.len(), 1);
                let (mimes, uris, actions) = &started[0];
                assert_eq!(mimes[0], crate::dnd::LUME_MIME);
                assert!(mimes.iter().any(|m| m == "text/uri-list"));
                assert_eq!(uris.as_deref(), Some(&b"file:///d/sub\r\n"[..]));
                assert_eq!(*actions, DndAction::Copy | DndAction::Move);
            }
            assert!(h.send(p, release()).0.is_empty());
            // Its end comes from the compositor.
            assert_eq!(h.send(p, Event::Dnd(DndEvent::Source(SourceEvent::Finished))).0, [Msg::DragEnd]);
            assert!(h.send(p, Event::Dnd(DndEvent::Source(SourceEvent::Finished))).0.is_empty());

            // A shaky click (5 px) on the item is a click: a double click opens.
            h.send(at, press());
            let p = Point::new(15.0, 10.0);
            h.send(p, moved(p));
            assert_eq!(h.send(p, release()).0, [Msg::Click]);
            assert_eq!(h.board.started.borrow().len(), 1);

            // On the empty space: the selection box, never a drag.
            let at = Point::new(400.0, 300.0);
            h.send(at, press());
            let p = Point::new(420.0, 320.0);
            assert_eq!(h.send(p, moved(p)).0, [Msg::MarqueeStart]);
            h.send(p, release());
            assert_eq!(h.board.started.borrow().len(), 1);
        }
    }
}
