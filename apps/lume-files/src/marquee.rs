// SPDX-License-Identifier: GPL-3.0-only
//! Rubber-band (marquee) drag-to-select overlay for the folder pane.
//!
//! Wraps the scrollable view so pressing and dragging with the primary mouse
//! button anywhere in the file area draws a translucent accent selection box
//! and live-selects intersecting items in content coordinates (surviving
//! scrolling and supporting auto-scroll near the top/bottom edges).

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, InputMethod, Renderer as _, Shell, mouse, overlay, renderer};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::{Background, Border, Color, Event, Length, Point, Rectangle, Size, Vector, touch, window};

/// Minimum pointer travel (logical px) before a press turns into a marquee drag.
const DRAG_THRESHOLD: f32 = 5.0;
/// Right-edge strip reserved for the scrollable's scrollbar track.
const SCROLLBAR_GUARD: f32 = 14.0;
/// Top/bottom viewport margin (logical px) that triggers edge auto-scroll.
const AUTO_SCROLL_ZONE: f32 = 36.0;
/// Maximum edge auto-scroll speed (logical px per frame).
const AUTO_SCROLL_MAX_STEP: f32 = 18.0;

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
        } else if (app_scroll_y - self.last_app_y).abs() > 0.01 {
            self.last_app_y = app_scroll_y;
            if (app_scroll_y - self.last_sent_y).abs() > 0.01 {
                self.live_y = app_scroll_y;
                self.last_sent_y = app_scroll_y;
                self.pending = None;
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

    /// Evaluates a raw `(tab_id, y, viewport_h)` emitted by `FastWheel`.
    /// Returns `Some(...)` only when `App` needs to react immediately (first
    /// measurement, viewport resize, tab/folder change, or crossing a thumbnail
    /// band).
    pub fn on_viewport(
        &mut self,
        tab_id: u64,
        y: f32,
        h: f32,
        watch_thumbs: bool,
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
            Some((tab_id, y, h))
        } else if (y - self.last_sent_y).abs() >= 0.5 {
            self.pending = Some((tab_id, y, h));
            None
        } else {
            None
        }
    }

    /// Flushes any stashed scroll offset once scrolling settles or before an
    /// interaction that depends on `tab.scroll_y` (keyboard, marquee, release).
    pub fn flush(&mut self) -> Option<(u64, f32, f32)> {
        let (tab_id, y, h) = self.pending.take()?;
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
) -> Element<'a, M> {
    Element::new(Marquee {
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
    })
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

        let mut saw_scroll = false;
        for msg in child_msgs {
            if let Some((tab_id, y, h)) = (self.extract_scroll)(&msg) {
                saw_scroll = true;
                if state.scroll.on_viewport(tab_id, y, h, self.watch_thumbs).is_some() {
                    shell.publish(msg);
                }
            } else {
                shell.publish(msg);
            }
        }

        let settled_frame = matches!(event, Event::Window(window::Event::RedrawRequested(_)))
            && !saw_scroll
            && child_redraw != window::RedrawRequest::NextFrame;
        let interaction_needs_sync = matches!(
            event,
            Event::Keyboard(keyboard::Event::KeyPressed { .. })
                | Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. })
        );
        if (settled_frame || interaction_needs_sync)
            && let Some((id, y, h)) = state.scroll.flush()
        {
            shell.publish((self.make_scrolled)(id, y, h));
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
        f.sync_from_app((1, 1), 0.0);

        // Initial measurement passes through so viewport_h is learned.
        assert_eq!(f.on_viewport(1, 0.0, 600.0, false), Some((1, 0.0, 600.0)));

        // 100 smooth scroll steps without thumbnail-capable items emit 0 messages
        // while keeping live_y exact for marquee selection.
        let mut emitted = 0usize;
        for step in 1..=100 {
            let y = step as f32 * 18.0;
            if f.on_viewport(1, y, 600.0, false).is_some() {
                emitted += 1;
            }
            assert_eq!(f.live_y(), y);
        }
        assert_eq!(emitted, 0, "intermediate scroll frames must not trigger app rebuilds");

        // When scrolling settles, exactly one Scrolled syncs the final offset.
        assert_eq!(f.flush(), Some((1, 1800.0, 600.0)));
        assert_eq!(f.flush(), None);
    }

    #[test]
    fn scroll_filter_emits_only_on_band_crossings_with_thumbs() {
        let mut f = ScrollFilter::default();
        f.sync_from_app((1, 1), 0.0);
        assert_eq!(f.on_viewport(1, 0.0, 600.0, true), Some((1, 0.0, 600.0)));

        let band = ScrollFilter::band(600.0); // 210.0 px
        let mut emitted = Vec::new();
        for step in 1..=100 {
            let y = step as f32 * 15.0; // 1500 px total
            if let Some(ev) = f.on_viewport(1, y, 600.0, true) {
                emitted.push(ev.1);
            }
        }
        // ~1500 / 210 = 7 band crossings instead of 100 rebuilds.
        assert!(emitted.len() <= 8, "expected band-throttled emissions, got {}", emitted.len());
        assert!(emitted.len() >= 6, "expected periodic thumbnail bands, got {}", emitted.len());
        for pair in emitted.windows(2) {
            assert!(pair[1] - pair[0] >= band, "emissions closer than band ({band})");
        }
        assert_eq!(f.flush(), Some((1, 1500.0, 600.0)));
    }

    #[test]
    fn scroll_filter_handles_resize_tab_switch_and_external_scroll() {
        let mut f = ScrollFilter::default();
        f.sync_from_app((1, 1), 0.0);
        assert_eq!(f.on_viewport(1, 0.0, 600.0, false), Some((1, 0.0, 600.0)));
        assert_eq!(f.on_viewport(1, 500.0, 600.0, false), None);

        // Stale app_scroll_y (0.0) during an unrelated view() must not clobber live_y.
        f.sync_from_app((1, 1), 0.0);
        assert_eq!(f.live_y(), 500.0);
        assert_eq!(f.effective_y((1, 1), 0.0), 500.0);

        // Viewport resize emits immediately, and a follow-up event in the same
        // batch (before App::view() echoes 500.0) must not reset live_y to 0.0.
        assert_eq!(f.on_viewport(1, 500.0, 720.0, false), Some((1, 500.0, 720.0)));
        f.sync_from_app((1, 1), 0.0);
        assert_eq!(f.live_y(), 500.0);
        assert_eq!(f.effective_y((1, 1), 0.0), 500.0);

        // Once App echoes 500.0 after advancing live_y further, live_y stays ahead.
        assert_eq!(f.on_viewport(1, 560.0, 720.0, false), None);
        f.sync_from_app((1, 1), 500.0);
        assert_eq!(f.live_y(), 560.0);

        // External scroll (keyboard reveal / zoom) updates live_y immediately.
        f.sync_from_app((1, 1), 120.0);
        assert_eq!(f.live_y(), 120.0);
        assert_eq!(f.flush(), None);

        // Folder navigation (scan_gen bump) resets tracking even in the same tab.
        f.sync_from_app((1, 2), 0.0);
        assert_eq!(f.live_y(), 0.0);
        assert_eq!(f.on_viewport(1, 0.0, 720.0, false), Some((1, 0.0, 720.0)));

        // Switching tabs resets tracking and reports the new tab's viewport.
        f.sync_from_app((2, 1), 0.0);
        assert_eq!(f.live_y(), 0.0);
        assert_eq!(f.on_viewport(2, 0.0, 720.0, false), Some((2, 0.0, 720.0)));
    }
}
