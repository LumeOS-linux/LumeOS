// SPDX-License-Identifier: GPL-3.0-only
//! Rubber-band (marquee) drag-to-select overlay for the folder pane.
//!
//! Wraps the scrollable view so pressing and dragging with the primary mouse
//! button anywhere in the file area draws a translucent accent selection box
//! and live-selects intersecting items in content coordinates (surviving
//! scrolling and supporting auto-scroll near the top/bottom edges).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::clipboard::{DndDestinationRectangles, DndSource, IconSurface, start_dnd};
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, InputMethod, Renderer as _, Shell, mouse, overlay, renderer};
use cosmic::iced::clipboard::dnd::DndAction;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Event, Length, Point, Rectangle, Shadow, Size, Vector, touch, window};
use cosmic::widget;
use cosmic_files::clipboard::{ClipboardCopy, ClipboardKind};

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
}

#[derive(Debug, Default)]
enum Phase {
    #[default]
    Idle,
    Pending {
        origin_window: Point,
        origin_content: Point,
        started_on_child: bool,
    },
    Active {
        origin_content: Point,
        current_content: Point,
        last_cursor: Point,
        last_emitted: Option<Rectangle>,
    },
}

/// Files and pill label resolved lazily when a drag begins over an item.
pub struct DragPayload {
    pub paths: Vec<PathBuf>,
    pub label: String,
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
    drag_window: Option<window::Id>,
    drag_dark: bool,
    on_item_drag: Option<Box<dyn Fn(Point) -> Option<DragPayload> + 'a>>,
}

impl<'a, M: 'a> Marquee<'a, M> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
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
    ) -> Self {
        Self {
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
            drag_window: None,
            drag_dark: false,
            on_item_drag: None,
        }
    }

    /// Enables Wayland file drag-and-drop when a drag starts on a child item.
    pub fn item_drag(
        mut self,
        window_id: Option<window::Id>,
        dark: bool,
        resolver: impl Fn(Point) -> Option<DragPayload> + 'a,
    ) -> Self {
        self.drag_window = window_id;
        self.drag_dark = dark;
        self.on_item_drag = Some(Box::new(resolver));
        self
    }
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(test), allow(dead_code))]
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
) -> Element<'a, M> {
    Element::new(Marquee::new(
        content,
        enabled,
        allow_empty_click,
        scope,
        scroll_y,
        watch_thumbs,
        sticky_top,
        extract_scroll,
        make_scrolled,
        on_start,
        on_move,
        on_auto_scroll,
        on_end,
        on_cancel,
        on_empty_click,
    ))
}

fn drag_ghost_pill(title: String, is_dark: bool) -> Element<'static, ()> {
    let (bg, edge, fg) = if is_dark {
        (
            Color::from_rgba(0.14, 0.16, 0.21, 0.92),
            Color::from_rgba(1.0, 1.0, 1.0, 0.22),
            Color::from_rgba(1.0, 1.0, 1.0, 0.94),
        )
    } else {
        (
            Color::from_rgba(0.99, 0.99, 1.0, 0.94),
            Color::from_rgba(0.059, 0.090, 0.165, 0.16),
            Color::from_rgba(0.059, 0.090, 0.165, 0.92),
        )
    };
    let label = lume_ui::text::emphasized(title, lume_ui::text::Style::Subheadline)
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(fg));
    widget::container(label)
        .padding([5.0, 14.0])
        .max_width(220.0)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                border: Border { radius: 999.0.into(), width: 1.0, color: edge },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, if is_dark { 0.45 } else { 0.20 }),
                    offset: Vector::new(0.0, 8.0),
                    blur_radius: 18.0,
                },
                ..Default::default()
            }
        })))
        .width(Length::Shrink)
        .height(Length::Fixed(28.0))
        .into()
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
        tree::State::new(State::default())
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
                    let child_captured = shell.is_event_captured();
                    if let (Some(win_pos), Some(rel)) = (cursor.position(), cursor.position_in(bounds))
                        && rel.y >= self.sticky_top
                        && rel.x <= (bounds.width - SCROLLBAR_GUARD).max(0.0)
                    {
                        state.phase = Phase::Pending {
                            origin_window: win_pos,
                            origin_content: Point::new(rel.x, rel.y + state.scroll.live_y()),
                            started_on_child: child_captured,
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
            } => match event {
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    if let Some(pos) = cursor.position()
                        && (pos.x - orig_win.x).hypot(pos.y - orig_win.y) >= DRAG_THRESHOLD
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
                            if let (Some(win_id), Some(resolver)) = (self.drag_window, self.on_item_drag.as_ref())
                                && let Some(payload) = resolver(orig_content)
                                && !payload.paths.is_empty()
                            {
                                state.phase = Phase::Idle;
                                let pill = drag_ghost_pill(payload.label, self.drag_dark);
                                let pill_state = pill.as_widget().state();
                                let copy = ClipboardCopy::new(ClipboardKind::Copy, &payload.paths);
                                start_dnd(
                                    clipboard,
                                    false,
                                    Some(DndSource::Surface(win_id)),
                                    Some(IconSurface::new(pill, pill_state, Vector::new(-12.0, -12.0))),
                                    Box::new(copy),
                                    DndAction::Copy | DndAction::Move,
                                );
                                shell.capture_event();
                                return;
                            }
                        }
                        if let Some((id, y, h)) = state.scroll.flush() {
                            shell.publish((self.make_scrolled)(id, y, h));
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

        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            child_layout.with_virtual_offset(layout.virtual_offset()),
            child_cursor,
            viewport,
        );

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
                let fill = Color { a: if dark { 0.16 } else { 0.14 }, ..accent };
                accent.a = if dark { 0.68 } else { 0.56 };
                renderer.with_layer(clip, |renderer| {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: draw_rect,
                            border: Border {
                                color: accent,
                                width: 1.0,
                                radius: 4.0.into(),
                            },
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

    #[test]
    fn dragging_item_starts_dnd_with_valid_icon_state_and_empty_space_starts_marquee() {
        use cosmic::iced::core::clipboard::{self, DynIconSurface};
        use cosmic::iced::clipboard::mime::AsMimeTypes;
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        use cosmic::widget;

        #[derive(Clone, Debug, PartialEq)]
        enum Msg {
            Scrolled(u64, f32, f32),
            Clicked,
            MarqueeStart,
            Other,
        }

        struct RecordingClipboard {
            starts: Vec<(bool, Option<DndSource>, Option<DynIconSurface>, Vec<u8>, DndAction)>,
        }

        impl Clipboard for RecordingClipboard {
            fn read(&self, _kind: clipboard::Kind) -> Option<String> {
                None
            }
            fn write(&mut self, _kind: clipboard::Kind, _contents: String) {}
            fn start_dnd(
                &mut self,
                internal: bool,
                source_surface: Option<DndSource>,
                icon_surface: Option<DynIconSurface>,
                content: Box<dyn AsMimeTypes + Send + 'static>,
                actions: DndAction,
            ) {
                let uri_list = content
                    .as_bytes("text/uri-list")
                    .map(|b| b.into_owned())
                    .unwrap_or_default();
                self.starts.push((internal, source_surface, icon_surface, uri_list, actions));
            }
        }

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let size = Size::new(400.0, 300.0);
        let win_id = window::Id::unique();

        let build_view = || -> Element<'static, Msg> {
            // A 40px-tall item button at the top, followed by empty space below.
            let row_btn = widget::button::custom(widget::Space::new().width(Length::Fill).height(40.0))
                .width(Length::Fill)
                .height(40.0)
                .on_press(Msg::Clicked);
            let body = widget::column::with_capacity(2)
                .push(row_btn)
                .push(widget::Space::new().width(Length::Fill).height(Length::Fill));
            Element::new(
                Marquee::new(
                    body,
                    true,
                    true,
                    (1, 1),
                    0.0,
                    false,
                    0.0,
                    |m| match *m {
                        Msg::Scrolled(id, y, h) => Some((id, y, h)),
                        _ => None,
                    },
                    Msg::Scrolled,
                    |_| Msg::MarqueeStart,
                    |_| Msg::Other,
                    |_, _| Msg::Other,
                    || Msg::Other,
                    || Msg::Other,
                    || Msg::Other,
                )
                .item_drag(Some(win_id), false, |pt| {
                    (pt.y < 40.0).then(|| DragPayload {
                        paths: vec![PathBuf::from("/tmp/dragme.txt")],
                        label: "dragme.txt".into(),
                    })
                }),
            )
        };

        // 1. Press on the item row and drag past DRAG_THRESHOLD: starts DnD,
        // does not fire Clicked or MarqueeStart, and the icon surface lays out
        // cleanly using the state provided to IconSurface (same path as iced_winit).
        let mut cache = Cache::default();
        let mut cb = RecordingClipboard { starts: Vec::new() };
        let mut msgs = Vec::new();
        let dispatch = |renderer: &mut cosmic::Renderer,
                        cache: &mut Cache,
                        cb: &mut RecordingClipboard,
                        msgs: &mut Vec<Msg>,
                        pt: Point,
                        event: Event| {
            let mut ui = UserInterface::build(build_view(), size, std::mem::take(cache), renderer);
            let _ = ui.update(&[event], mouse::Cursor::Available(pt), renderer, cb, msgs);
            *cache = ui.into_cache();
        };

        dispatch(
            &mut renderer,
            &mut cache,
            &mut cb,
            &mut msgs,
            Point::new(50.0, 20.0),
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        );
        dispatch(
            &mut renderer,
            &mut cache,
            &mut cb,
            &mut msgs,
            Point::new(80.0, 25.0),
            Event::Mouse(mouse::Event::CursorMoved { position: Point::new(80.0, 25.0) }),
        );
        assert_eq!(cb.starts.len(), 1, "expected exactly 1 start_dnd call");
        assert!(msgs.is_empty(), "item drag must not click or start marquee, got {msgs:?}");
        let (internal, source, icon, uri_list, actions) = cb.starts.pop().unwrap();
        assert!(!internal);
        assert!(matches!(source, Some(DndSource::Surface(id)) if id == win_id));
        assert!(String::from_utf8_lossy(&uri_list).contains("file:///tmp/dragme.txt"));
        assert!(actions.contains(DndAction::Copy) && actions.contains(DndAction::Move));

        let mut icon = icon.expect("ghost pill icon").downcast::<cosmic::Theme, cosmic::Renderer>();
        let lim = layout::Limits::new(Size::new(1.0, 1.0), size);
        let mut icon_tree = Tree {
            id: icon.element.as_widget().id(),
            tag: icon.element.as_widget().tag(),
            state: icon.state,
            children: icon.element.as_widget().children(),
        };
        let node = icon.element.as_widget_mut().layout(&mut icon_tree, &renderer, &lim);
        icon.element.as_widget_mut().diff(&mut icon_tree);
        assert!(node.size().width > 0.0 && node.size().height > 0.0);

        // 2. Press on empty space below the item and drag: starts marquee, not DnD.
        dispatch(
            &mut renderer,
            &mut cache,
            &mut cb,
            &mut msgs,
            Point::new(50.0, 120.0),
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        );
        dispatch(
            &mut renderer,
            &mut cache,
            &mut cb,
            &mut msgs,
            Point::new(90.0, 160.0),
            Event::Mouse(mouse::Event::CursorMoved { position: Point::new(90.0, 160.0) }),
        );
        assert!(cb.starts.is_empty(), "empty-space drag must not start DnD");
        assert!(msgs.contains(&Msg::MarqueeStart), "expected MarqueeStart, got {msgs:?}");
    }
}
