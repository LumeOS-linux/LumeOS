//! Virtualized vertical list with stable ring-pool slots (`slot = row % pool_len`).
//!
//! Only the rows inside the visible viewport plus an overscan margin (`slack`)
//! are built as widgets. Each active row `r` always lives at child index
//! `r % pool_len` so that scrolling by `k` rows replaces only the `k` entering
//! slots while the remaining rows keep their widget [`Tree`] and cached
//! `cosmic-text` paragraphs intact.
//!
//! The widget reads its visible slice directly from the `viewport` rectangle
//! passed by an enclosing scrollable (such as [`crate::shell::fast_wheel::FastWheel`]
//! or `iced::widget::Scrollable`) during [`Widget::update`] and emits an
//! [`Update`] message **only when the visible row range (or slot-pool capacity)
//! actually changes** — never on every scrolled pixel. Live scroll metrics are
//! mirrored into [`State`] through a `Cell` so keyboard navigation
//! ([`State::reveal_offset`]) works with zero scroll messages.
//!
//! Rows of uneven heights, or cells of a grid, whose places the caller knows
//! by itself: [`placed`] shows the few it is given, each where it says and
//! known by its key.

use std::cell::Cell;
use std::rc::Rc;

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::operation::Operation;
use cosmic::iced::advanced::widget::tree::{self, Tree};
use cosmic::iced::advanced::{Clipboard, Shell, Widget, mouse, overlay, renderer};
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector};
use cosmic::widget;

/// Default overscan rows kept above and below the viewport.
pub const DEFAULT_SLACK: usize = 2;

/// Inclusive-start, exclusive-end row range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Range {
    pub start: usize,
    pub end: usize,
}

impl Range {
    /// Number of rows in this range.
    #[inline]
    pub fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// True when no rows are included (`start >= end`).
    #[inline]
    pub fn is_empty(self) -> bool {
        self.start >= self.end
    }

    /// Standard Rust range iterator `start..end`.
    #[inline]
    pub fn iter(self) -> std::ops::Range<usize> {
        self.start..self.end
    }

    /// Whether `row` falls inside `[start, end)`.
    #[inline]
    pub fn contains(self, row: usize) -> bool {
        row >= self.start && row < self.end
    }
}

/// Live scroll geometry observed by [`VirtualList::update`] without emitting a
/// message, used by keyboard helpers such as [`State::reveal_offset`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Metrics {
    pub offset: f32,
    pub viewport_height: f32,
    pub content_height: f32,
}

impl Metrics {
    /// Maximum vertical scroll offset (`(content_height - viewport_height).max(0.0)`).
    pub fn max_offset(self) -> f32 {
        (self.content_height - self.viewport_height).max(0.0)
    }
}

/// Emitted by [`VirtualList`] only when the visible row window or slot pool
/// capacity changes. Apply it to [`State::apply`] in `update()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Update {
    pub range: Range,
    pub pool_len: usize,
}

/// Stable child-slot index in `0..pool_len` for `row`: `row % pool_len`.
#[inline]
pub fn slot_of(row: usize, pool_len: usize) -> usize {
    debug_assert!(pool_len > 0);
    row % pool_len
}

/// Total logical height of `count` uniform rows with `spacing` and vertical padding.
pub fn total_height(
    count: usize,
    row_height: f32,
    spacing: f32,
    padding_top: f32,
    padding_bottom: f32,
) -> f32 {
    let items = if count == 0 {
        0.0
    } else {
        count as f32 * row_height.max(0.0) + count.saturating_sub(1) as f32 * spacing.max(0.0)
    };
    padding_top.max(0.0) + items + padding_bottom.max(0.0)
}

/// Computes the visible row range `[start, end)` plus `slack` overscan rows on
/// both sides, clamping cleanly for empty lists and offsets past the end.
pub fn compute_range(
    count: usize,
    row_height: f32,
    spacing: f32,
    padding_top: f32,
    slack: usize,
    offset: f32,
    viewport_height: f32,
) -> Range {
    let pitch = row_height + spacing.max(0.0);
    if count == 0 || pitch <= 0.0 || !pitch.is_finite() {
        return Range::default();
    }
    let vh = viewport_height.max(0.0);
    let total = total_height(count, row_height, spacing, padding_top, 0.0);
    let max_offset = (total - vh).max(0.0);
    let y = offset.clamp(0.0, max_offset);
    let top = (y - padding_top.max(0.0)).max(0.0);
    let first_vis = (top / pitch).floor() as usize;
    let visible_rows = if vh > 0.0 { (vh / pitch).ceil() as usize } else { 0 };
    // Keep a fixed row span (`visible_rows + 1`) anchored on `first_vis` so
    // `start` and `end` advance together on row boundaries rather than firing
    // twice per row when `viewport_height` is an exact multiple of `pitch`.
    let last_vis = if vh > 0.0 { first_vis.saturating_add(visible_rows + 1) } else { first_vis };
    let start = first_vis.saturating_sub(slack).min(count);
    let end = last_vis.saturating_add(slack).min(count);
    Range { start, end }
}

/// Computes a stable ring-pool capacity large enough for `needed` rows.
///
/// The pool capacity only grows when a taller viewport requires more slots and
/// never shrinks, keeping `row % pool_len` invariant while scrolling.
pub fn compute_pool_len(current: usize, needed: usize, slack: usize) -> usize {
    if needed == 0 {
        return current.max(1);
    }
    if needed > current {
        needed + slack.max(2)
    } else {
        current.max(1)
    }
}

/// Tracks which row index occupies each fixed ring slot (`slot = row % len`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RingPool {
    slots: Vec<Option<usize>>,
}

impl RingPool {
    /// Current slot assignments (`slots[slot] = Some(row)` or `None` if vacant).
    pub fn slots(&self) -> &[Option<usize>] {
        &self.slots
    }

    /// Updates slot assignments for `range` in a ring of length `pool_len` and
    /// returns how many slots received a newly entered row.
    pub fn sync(&mut self, range: Range, pool_len: usize) -> usize {
        if pool_len == 0 || range.is_empty() {
            self.slots.clear();
            return 0;
        }
        debug_assert!(range.len() <= pool_len, "range ({}) exceeds pool_len ({pool_len})", range.len());
        if self.slots.len() != pool_len {
            self.slots.clear();
            self.slots.resize(pool_len, None);
        }
        let mut next = vec![None; pool_len];
        for row in range.iter() {
            next[slot_of(row, pool_len)] = Some(row);
        }
        let mut rebuilt = 0;
        for (cur, want) in self.slots.iter_mut().zip(next) {
            if *cur != want {
                if want.is_some() {
                    rebuilt += 1;
                }
                *cur = want;
            }
        }
        rebuilt
    }
}

/// Caller-owned state for a [`VirtualList`].
#[derive(Debug)]
pub struct State {
    range: Range,
    pool_len: usize,
    slack: usize,
    initial_rows: usize,
    generation: u64,
    metrics: Rc<Cell<Metrics>>,
}

impl Default for State {
    fn default() -> Self {
        Self::new(16)
    }
}

impl State {
    /// Creates state pre-sized for `initial_rows` visible rows on the first
    /// paint (before the first layout/viewport measurement arrives).
    pub fn new(initial_rows: usize) -> Self {
        let initial_rows = initial_rows.max(1);
        let slack = DEFAULT_SLACK;
        let initial_end = initial_rows + 1 + slack;
        Self {
            range: Range { start: 0, end: initial_end },
            pool_len: initial_end + slack + 2,
            slack,
            initial_rows,
            generation: 0,
            metrics: Rc::new(Cell::new(Metrics::default())),
        }
    }

    /// Overrides the overscan row count above and below the viewport.
    pub fn with_slack(mut self, slack: usize) -> Self {
        self.slack = slack;
        let initial_end = self.initial_rows + 1 + slack;
        self.range = Range { start: 0, end: initial_end };
        self.pool_len = initial_end + slack + 2;
        self
    }

    /// Applies an [`Update`] message emitted by [`VirtualList`].
    pub fn apply(&mut self, update: Update) {
        self.range = update.range;
        self.pool_len = update.pool_len.max(update.range.len()).max(1);
    }

    /// Resets the window back to the top (call when changing query/category
    /// alongside `scrollable::snap_to(..., START)`). Also bumps the generation
    /// so widget state in reused slots does not leak across list replacements.
    pub fn reset(&mut self) {
        let initial_end = self.initial_rows + 1 + self.slack;
        self.range = Range { start: 0, end: initial_end };
        self.pool_len = self.pool_len.max(initial_end + self.slack + 2);
        self.generation = self.generation.wrapping_add(1);
        let mut m = self.metrics.get();
        m.offset = 0.0;
        self.metrics.set(m);
    }

    /// Active row range clamped to `count` rows. If the list shrank while
    /// scrolled near the end, this immediately clamps to the new tail so the
    /// view never renders blank or out-of-bounds rows.
    pub fn range(&self, count: usize) -> Range {
        if count == 0 {
            return Range::default();
        }
        let max_win = self.pool_len.max(1).min(count);
        if self.range.end > count {
            let win = self.range.len().max(self.initial_rows + self.slack).min(max_win);
            Range { start: count - win, end: count }
        } else if self.range.is_empty() {
            let win = (self.initial_rows + self.slack).min(max_win);
            Range { start: 0, end: win }
        } else {
            let end = self.range.end.min(count);
            let start = self.range.start.max(end.saturating_sub(max_win)).min(end);
            Range { start, end }
        }
    }

    /// Current ring-pool slot count.
    pub fn pool_len(&self) -> usize {
        self.pool_len
    }

    /// Overscan rows kept on each side of the viewport.
    pub fn slack(&self) -> usize {
        self.slack
    }

    /// Latest scroll metrics observed by the widget (always current, zero messages).
    pub fn metrics(&self) -> Metrics {
        self.metrics.get()
    }

    /// Latest vertical scroll offset in logical pixels.
    pub fn offset(&self) -> f32 {
        self.metrics.get().offset
    }

    /// Latest viewport height in logical pixels.
    pub fn viewport_height(&self) -> f32 {
        self.metrics.get().viewport_height
    }

    /// Computes the target vertical scroll offset needed to bring `row` fully
    /// into view, or `None` if `row` is already visible (or viewport height is
    /// not yet known).
    pub fn reveal_offset(&self, row: usize, row_height: f32, spacing: f32, padding_top: f32) -> Option<f32> {
        let m = self.metrics.get();
        if m.viewport_height <= 0.0 {
            return None;
        }
        let pitch = row_height + spacing.max(0.0);
        let top = padding_top.max(0.0) + row as f32 * pitch;
        let bottom = top + row_height;
        if top < m.offset {
            Some(top.max(0.0))
        } else if bottom > m.offset + m.viewport_height {
            Some((bottom - m.viewport_height).max(0.0))
        } else {
            None
        }
    }
}

/// Builds a [`VirtualList`] widget for `count` uniform-height rows.
///
/// `row_view(row)` is invoked ONLY for rows in `state.range(count)` and placed
/// into fixed ring slot `row % pool_len`.
pub fn virtual_list<'a, M: 'a>(
    state: &State,
    count: usize,
    row_height: f32,
    on_change: impl Fn(Update) -> M + 'a,
    row_view: impl FnMut(usize) -> Element<'a, M>,
) -> VirtualList<'a, M> {
    VirtualList::new(state, count, row_height, on_change, row_view)
}

struct Slot<'a, M> {
    row: Option<usize>,
    element: Element<'a, M>,
}

/// Fixed-slot ring-pool virtualized vertical list widget.
pub struct VirtualList<'a, M> {
    count: usize,
    row_height: f32,
    spacing: f32,
    padding_top: f32,
    padding_bottom: f32,
    width: Length,
    slack: usize,
    range: Range,
    pool_len: usize,
    generation: u64,
    metrics: Rc<Cell<Metrics>>,
    on_change: Box<dyn Fn(Update) -> M + 'a>,
    slots: Vec<Slot<'a, M>>,
}

impl<'a, M: 'a> VirtualList<'a, M> {
    /// Creates a [`VirtualList`] from `state`, calling `row_view(row)` only
    /// for rows currently inside `state.range(count)`.
    pub fn new(
        state: &State,
        count: usize,
        row_height: f32,
        on_change: impl Fn(Update) -> M + 'a,
        mut row_view: impl FnMut(usize) -> Element<'a, M>,
    ) -> Self {
        let range = state.range(count);
        let pool_len = state.pool_len().max(range.len()).max(1);
        let slots = if range.is_empty() {
            Vec::new()
        } else {
            let mut v: Vec<Slot<'a, M>> =
                (0..pool_len).map(|_| Slot { row: None, element: widget::Space::new().into() }).collect();
            for row in range.iter() {
                let idx = slot_of(row, pool_len);
                v[idx] = Slot { row: Some(row), element: row_view(row) };
            }
            v
        };
        Self {
            count,
            row_height: row_height.max(1.0),
            spacing: 0.0,
            padding_top: 0.0,
            padding_bottom: 0.0,
            width: Length::Fill,
            slack: state.slack(),
            range,
            pool_len,
            generation: state.generation,
            metrics: Rc::clone(&state.metrics),
            on_change: Box::new(on_change),
            slots,
        }
    }

    /// Sets the list width (defaults to `Length::Fill`).
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    /// Sets vertical spacing between rows in logical pixels (defaults to `0.0`).
    pub fn spacing(mut self, spacing: f32) -> Self {
        self.spacing = spacing.max(0.0);
        self
    }

    /// Sets top padding inside the list's content coordinate space.
    pub fn padding_top(mut self, top: f32) -> Self {
        self.padding_top = top.max(0.0);
        self
    }

    /// Sets bottom padding inside the list's content coordinate space.
    pub fn padding_bottom(mut self, bottom: f32) -> Self {
        self.padding_bottom = bottom.max(0.0);
        self
    }

    #[inline]
    fn pitch(&self) -> f32 {
        self.row_height + self.spacing
    }

    /// Vertical y-offset of `row` in logical pixels within the list's content bounds.
    #[inline]
    pub fn row_y(&self, row: usize) -> f32 {
        self.padding_top + row as f32 * self.pitch()
    }

    #[inline]
    fn total_h(&self) -> f32 {
        total_height(self.count, self.row_height, self.spacing, self.padding_top, self.padding_bottom)
    }

    /// Computes the next [`Update`] to publish for `(visible_y, visible_h)`, or
    /// `None` if the active window and pool capacity are already up to date.
    fn pending_update(&self, last_reported: Option<Update>, visible_y: f32, visible_h: f32) -> Option<Update> {
        if visible_h <= 0.0 {
            return None;
        }
        let wanted = compute_range(
            self.count,
            self.row_height,
            self.spacing,
            self.padding_top,
            self.slack,
            visible_y,
            visible_h,
        );
        let wanted_pool = compute_pool_len(self.pool_len, wanted.len(), self.slack);
        let next = Update { range: wanted, pool_len: wanted_pool };
        let current = Update { range: self.range, pool_len: self.pool_len };
        if next != current && last_reported != Some(next) {
            Some(next)
        } else {
            None
        }
    }
}

#[derive(Debug, Default)]
struct WidgetState {
    last_reported: Option<Update>,
    generation: u64,
    pool: RingPool,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for VirtualList<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<WidgetState>()
    }

    fn state(&self) -> tree::State {
        let mut ws = WidgetState { last_reported: None, generation: self.generation, pool: RingPool::default() };
        ws.pool.sync(self.range, self.slots.len());
        tree::State::new(ws)
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.width, Length::Fixed(self.total_h()))
    }

    fn children(&self) -> Vec<Tree> {
        self.slots.iter().map(|s| Tree::new(&s.element)).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        let ws = tree.state.downcast_mut::<WidgetState>();
        let reset = ws.generation != self.generation;
        if reset || ws.last_reported.is_some_and(|u| u.range != self.range || u.pool_len != self.pool_len) {
            ws.last_reported = None;
        }
        ws.generation = self.generation;
        // Snapshot each slot's previous row before syncing: when a slot moves
        // to a different row (e.g. row 3 -> row 23 on scroll or jump) or the
        // list was reset, rebuild its Tree fresh so state never leaks.
        let prev_slots = if reset { Vec::new() } else { ws.pool.slots().to_vec() };
        ws.pool.sync(self.range, self.slots.len());

        let wanted = self.slots.len();
        if tree.children.len() > wanted {
            tree.children.truncate(wanted);
        }
        for (i, slot) in self.slots.iter_mut().enumerate() {
            let prev_row = prev_slots.get(i).copied().flatten();
            match tree.children.get_mut(i) {
                Some(child) if !reset && prev_row == slot.row => child.diff(slot.element.as_widget_mut()),
                Some(child) => *child = Tree::new(&slot.element),
                None => tree.children.push(Tree::new(&slot.element)),
            }
        }
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let total_h = self.total_h();
        let padding_top = self.padding_top;
        let pitch = self.pitch();
        let size = limits.resolve(self.width, Length::Fixed(total_h), Size::new(0.0, total_h));
        let max_w = size.width;
        let row_limits = layout::Limits::new(Size::new(0.0, self.row_height), Size::new(max_w, self.row_height));

        let mut nodes = Vec::with_capacity(self.slots.len());
        for (slot, child_tree) in self.slots.iter_mut().zip(tree.children.iter_mut()) {
            if let Some(row) = slot.row {
                let mut node = slot.element.as_widget_mut().layout(child_tree, renderer, &row_limits);
                node.move_to_mut(Point::new(0.0, padding_top + row as f32 * pitch));
                nodes.push(node);
            } else {
                nodes.push(layout::Node::new(Size::ZERO));
            }
        }
        layout::Node::with_children(Size::new(max_w, total_h), nodes)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        let vo = layout.virtual_offset();
        for ((slot, child_tree), child_layout) in
            self.slots.iter_mut().zip(tree.children.iter_mut()).zip(layout.children())
        {
            if slot.row.is_some() {
                slot.element
                    .as_widget_mut()
                    .operate(child_tree, child_layout.with_virtual_offset(vo), renderer, operation);
            }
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
        let bounds = layout.bounds();
        let vo = layout.virtual_offset();
        let visible_y = (viewport.y - bounds.y).max(0.0);
        let visible_h = viewport.height.max(0.0);
        self.metrics.set(Metrics {
            offset: visible_y,
            viewport_height: visible_h,
            content_height: bounds.height,
        });

        let ws = tree.state.downcast_mut::<WidgetState>();
        if let Some(next) = self.pending_update(ws.last_reported, visible_y, visible_h) {
            ws.last_reported = Some(next);
            shell.publish((self.on_change)(next));
        }

        for ((slot, child_tree), child_layout) in
            self.slots.iter_mut().zip(tree.children.iter_mut()).zip(layout.children())
        {
            if slot.row.is_some() {
                slot.element.as_widget_mut().update(
                    child_tree,
                    event,
                    child_layout.with_virtual_offset(vo),
                    cursor,
                    renderer,
                    clipboard,
                    shell,
                    viewport,
                );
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
        let vo = layout.virtual_offset();
        for ((slot, child_tree), child_layout) in self.slots.iter().zip(tree.children.iter()).zip(layout.children()) {
            if slot.row.is_none() {
                continue;
            }
            let interaction = slot.element.as_widget().mouse_interaction(
                child_tree,
                child_layout.with_virtual_offset(vo),
                cursor,
                viewport,
                renderer,
            );
            if interaction != mouse::Interaction::None {
                return interaction;
            }
        }
        mouse::Interaction::None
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
        let vo = layout.virtual_offset();
        for ((slot, child_tree), child_layout) in self.slots.iter().zip(tree.children.iter()).zip(layout.children()) {
            if slot.row.is_none() {
                continue;
            }
            if !child_layout.bounds().intersects(viewport) {
                continue;
            }
            slot.element.as_widget().draw(
                child_tree,
                renderer,
                theme,
                style,
                child_layout.with_virtual_offset(vo),
                cursor,
                viewport,
            );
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
        let vo = layout.virtual_offset();
        for ((slot, child_tree), child_layout) in
            self.slots.iter_mut().zip(tree.children.iter_mut()).zip(layout.children())
        {
            if slot.row.is_none() {
                continue;
            }
            if let Some(ov) = slot.element.as_widget_mut().overlay(
                child_tree,
                child_layout.with_virtual_offset(vo),
                renderer,
                viewport,
                translation,
            ) {
                return Some(ov);
            }
        }
        None
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut DndDestinationRectangles,
    ) {
        let vo = layout.virtual_offset();
        for ((slot, child_tree), child_layout) in self.slots.iter().zip(tree.children.iter()).zip(layout.children()) {
            if slot.row.is_some() {
                slot.element.as_widget().drag_destinations(
                    child_tree,
                    child_layout.with_virtual_offset(vo),
                    renderer,
                    dnd_rectangles,
                );
            }
        }
    }
}

impl<'a, M: 'a> From<VirtualList<'a, M>> for Element<'a, M> {
    fn from(list: VirtualList<'a, M>) -> Self {
        Element::new(list)
    }
}

/// A child of [`placed`]: where it is in the content, and what it is.
pub struct Placed<'a, M> {
    /// The same thing keeps its widget state under the same key, wherever it
    /// moves to; another key starts anew.
    pub key: u64,
    pub x: f32,
    pub y: f32,
    /// None: what `x` leaves on both sides.
    pub width: Option<f32>,
    pub element: Element<'a, M>,
}

/// Content `height` px high holding `children` only, each at its place: what
/// is on screen (and around) of a listing too long to be built whole. The
/// caller builds them again when the viewport leaves them.
pub fn placed<'a, M: 'a>(height: f32, children: Vec<Placed<'a, M>>) -> Element<'a, M> {
    Element::new(PlacedList { height: height.max(0.0), children })
}

struct PlacedList<'a, M> {
    height: f32,
    children: Vec<Placed<'a, M>>,
}

/// The keys of the children, in the tree's order.
#[derive(Default)]
struct PlacedState(Vec<u64>);

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for PlacedList<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<PlacedState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(PlacedState(self.children.iter().map(|c| c.key).collect()))
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(self.height))
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(|c| Tree::new(&c.element)).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        let keys = &mut tree.state.downcast_mut::<PlacedState>().0;
        let had = std::mem::take(keys).into_iter().zip(std::mem::take(&mut tree.children));
        // Several under one key (a listing may repeat a file): in their order.
        let mut old: std::collections::HashMap<u64, std::collections::VecDeque<Tree>> = Default::default();
        for (key, child) in had {
            old.entry(key).or_default().push_back(child);
        }
        keys.reserve(self.children.len());
        tree.children.reserve(self.children.len());
        for child in &mut self.children {
            let kept = old.get_mut(&child.key).and_then(std::collections::VecDeque::pop_front);
            let mut state = kept.unwrap_or_else(|| Tree::new(&child.element));
            state.diff(child.element.as_widget_mut());
            keys.push(child.key);
            tree.children.push(state);
        }
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let width = limits.max().width;
        let nodes = self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .map(|(child, tree)| {
                let w = child.width.unwrap_or(width - 2.0 * child.x).max(0.0);
                let limits = layout::Limits::new(Size::ZERO, Size::new(w, f32::INFINITY));
                let node = child.element.as_widget_mut().layout(tree, renderer, &limits);
                node.move_to(Point::new(child.x, child.y))
            })
            .collect();
        layout::Node::with_children(Size::new(width, self.height), nodes)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        let vo = layout.virtual_offset();
        for ((child, tree), layout) in self.children.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            child.element.as_widget_mut().operate(tree, layout.with_virtual_offset(vo), renderer, operation);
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
        let vo = layout.virtual_offset();
        for ((child, tree), layout) in self.children.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            let layout = layout.with_virtual_offset(vo);
            child.element.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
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
        let vo = layout.virtual_offset();
        self.children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((child, tree), layout)| {
                let layout = layout.with_virtual_offset(vo);
                child.element.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or_default()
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
        let vo = layout.virtual_offset();
        for ((child, tree), layout) in self.children.iter().zip(&tree.children).zip(layout.children()) {
            if layout.bounds().intersects(viewport) {
                let layout = layout.with_virtual_offset(vo);
                child.element.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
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
        let vo = layout.virtual_offset();
        let overlays: Vec<_> = self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
            .filter_map(|((child, tree), layout)| {
                let layout = layout.with_virtual_offset(vo);
                child.element.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
            })
            .collect();
        (!overlays.is_empty()).then(|| overlay::Group::with_children(overlays).overlay())
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut DndDestinationRectangles,
    ) {
        let vo = layout.virtual_offset();
        for ((child, tree), layout) in self.children.iter().zip(&tree.children).zip(layout.children()) {
            let layout = layout.with_virtual_offset(vo);
            child.element.as_widget().drag_destinations(tree, layout, renderer, dnd_rectangles);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_placed_child_keeps_its_state_by_its_key() {
        // A child whose state is a number of its own.
        struct Numbered(u32);
        impl Widget<(), cosmic::Theme, cosmic::Renderer> for Numbered {
            fn state(&self) -> tree::State {
                tree::State::new(self.0)
            }
            fn tag(&self) -> tree::Tag {
                tree::Tag::of::<u32>()
            }
            fn size(&self) -> Size<Length> {
                Size::new(Length::Fill, Length::Fixed(10.0))
            }
            fn layout(&mut self, _: &mut Tree, _: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
                layout::atomic(limits, Length::Fill, 10.0)
            }
            fn draw(
                &self,
                _: &Tree,
                _: &mut cosmic::Renderer,
                _: &cosmic::Theme,
                _: &renderer::Style,
                _: Layout<'_>,
                _: mouse::Cursor,
                _: &Rectangle,
            ) {
            }
        }
        let list = |keys: &[u64], made: u32| {
            let children = keys
                .iter()
                .map(|&key| Placed { key, x: 0.0, y: key as f32 * 10.0, width: None, element: Element::new(Numbered(made)) })
                .collect();
            placed::<()>(1000.0, children)
        };
        let mut first = list(&[1, 2, 3, 3], 1);
        let mut tree = Tree::new(&first);
        tree.diff(first.as_widget_mut());
        let made = |tree: &Tree| tree.children.iter().map(|c| *c.state.downcast_ref::<u32>()).collect::<Vec<_>>();
        assert_eq!(made(&tree), [1, 1, 1, 1]);
        // Scrolled by one, and one of the twins gone.
        tree.diff(list(&[2, 3, 4], 2).as_widget_mut());
        assert_eq!(made(&tree), [1, 1, 2]);
        // Moved around.
        tree.diff(list(&[4, 9, 2], 3).as_widget_mut());
        assert_eq!(made(&tree), [2, 3, 1]);
    }

    fn step_scroll(
        state: &mut State,
        pool: &mut RingPool,
        count: usize,
        row_h: f32,
        offset: f32,
        vh: f32,
    ) -> (bool, usize) {
        let range = compute_range(count, row_h, 0.0, 0.0, state.slack(), offset, vh);
        let pool_len = compute_pool_len(state.pool_len(), range.len(), state.slack());
        let next = Update { range, pool_len };
        let cur = Update { range: state.range(count), pool_len: state.pool_len() };
        if next != cur {
            state.apply(next);
            let rebuilt = pool.sync(state.range(count), state.pool_len());
            (true, rebuilt)
        } else {
            (false, 0)
        }
    }

    #[test]
    fn scrolling_n_rows_rebuilds_only_n_rows_and_skips_subrow_pixels() {
        let count = 200;
        let row_h = 40.0;
        let vh = 320.0; // 8 visible rows
        let mut state = State::new(8).with_slack(2);
        let mut pool = RingPool::default();

        // Initial sync at y = 0: range 0..11 (8 visible + 1 partial-row guard + 2 slack).
        let init_range = compute_range(count, row_h, 0.0, 0.0, state.slack(), 0.0, vh);
        state.apply(Update { range: init_range, pool_len: state.pool_len() });
        assert_eq!(init_range, Range { start: 0, end: 11 });
        assert_eq!(pool.sync(init_range, state.pool_len()), 11);
        let fixed_pool_len = state.pool_len();

        // Sub-row pixel scroll inside row 0 triggers ZERO view updates and ZERO rebuilds.
        for px in [1.0, 5.0, 17.0, 39.5] {
            let (changed, rebuilt) = step_scroll(&mut state, &mut pool, count, row_h, px, vh);
            assert!(!changed && rebuilt == 0, "sub-row pixel {px} must not trigger view()");
        }
        // Scrolling 30 rows in 10 px steps (120 frames) runs view() ONCE per row
        // and rebuilds ONLY the 30 newly entered slots.
        let mut view_runs = 0usize;
        let mut total_rebuilt = 0usize;
        let n_rows = 30usize;
        for step in 1..=(n_rows * 4) {
            let y = step as f32 * 10.0; // 10 px per frame = 4 frames per row
            let (changed, rebuilt) = step_scroll(&mut state, &mut pool, count, row_h, y, vh);
            if changed {
                view_runs += 1;
                total_rebuilt += rebuilt;
            }
            // Pool size stayed invariant so row % pool_len never shuffled.
            assert_eq!(state.pool_len(), fixed_pool_len);
            // Every active row sits at its exact ring slot row % pool_len.
            let active = state.range(count);
            for r in active.iter() {
                assert_eq!(pool.slots()[slot_of(r, fixed_pool_len)], Some(r));
            }
        }
        assert_eq!(view_runs, n_rows, "view() must run once per row crossed, not per pixel");
        assert_eq!(total_rebuilt, n_rows, "scrolling {n_rows} rows must rebuild only {n_rows} slots");
    }

    #[test]
    fn scroll_to_end_and_back_preserves_stable_slots() {
        let count = 150;
        let row_h = 40.0;
        let vh = 320.0;
        let max_y = total_height(count, row_h, 0.0, 0.0, 0.0) - vh;
        let mut state = State::new(8).with_slack(2);
        let mut pool = RingPool::default();
        pool.sync(state.range(count), state.pool_len());

        // Walk down to the very end, 1 row per step.
        let mut y = 0.0;
        while y < max_y {
            y = (y + row_h).min(max_y);
            let (_, rebuilt) = step_scroll(&mut state, &mut pool, count, row_h, y, vh);
            assert!(rebuilt <= 1, "single-row step rebuilt {rebuilt} slots");
        }
        let end_range = state.range(count);
        assert_eq!(end_range.end, count);
        assert!(end_range.contains(count - 1));
        for r in end_range.iter() {
            assert_eq!(pool.slots()[slot_of(r, state.pool_len())], Some(r));
        }

        // Walk back to the top, 1 row per step.
        while y > 0.0 {
            y = (y - row_h).max(0.0);
            let (_, rebuilt) = step_scroll(&mut state, &mut pool, count, row_h, y, vh);
            assert!(rebuilt <= 1, "single-row step back rebuilt {rebuilt} slots");
        }
        assert_eq!(state.range(count), Range { start: 0, end: 11 });
        for r in 0..11 {
            assert_eq!(pool.slots()[slot_of(r, state.pool_len())], Some(r));
        }
    }

    #[test]
    fn shrinking_list_while_scrolled_at_end_clamps_cleanly() {
        let row_h = 40.0;
        let vh = 320.0;
        let mut state = State::new(8).with_slack(2);
        let mut pool = RingPool::default();

        // Scroll to the end of a 500-row list.
        let max_y = total_height(500, row_h, 0.0, 0.0, 0.0) - vh;
        let _ = step_scroll(&mut state, &mut pool, 500, row_h, max_y, vh);
        assert_eq!(state.range(500), Range { start: 490, end: 500 });

        // List shrinks to 15 rows while scroll state is still near 500:
        // range(15) immediately clamps to the valid tail (never empty or OOB).
        let clamped = state.range(15);
        assert_eq!(clamped.end, 15);
        assert!(!clamped.is_empty());
        assert!(clamped.start < clamped.end);

        // Next viewport sync settles to the new tail cleanly.
        let _ = step_scroll(&mut state, &mut pool, 15, row_h, max_y, vh);
        assert_eq!(state.range(15), Range { start: 5, end: 15 });

        // Shrink further to 3 rows (smaller than viewport); view()+diff() syncs the pool.
        assert_eq!(state.range(3), Range { start: 0, end: 3 });
        let _ = step_scroll(&mut state, &mut pool, 3, row_h, max_y, vh);
        pool.sync(state.range(3), state.pool_len());
        assert_eq!(state.range(3), Range { start: 0, end: 3 });
        assert_eq!(pool.slots().iter().flatten().count(), 3);
    }

    #[test]
    fn empty_list_builds_zero_rows_and_emits_no_updates() {
        let mut state = State::new(8).with_slack(2);
        let mut pool = RingPool::default();

        assert_eq!(total_height(0, 40.0, 4.0, 0.0, 0.0), 0.0);
        assert_eq!(state.range(0), Range { start: 0, end: 0 });
        assert_eq!(compute_range(0, 40.0, 4.0, 0.0, 2, 100.0, 320.0), Range::default());
        assert_eq!(pool.sync(state.range(0), state.pool_len()), 0);
        assert!(pool.slots().is_empty());

        let mut built = 0usize;
        let vl: VirtualList<'_, Update> = virtual_list(&state, 0, 40.0, |u| u, |_| {
            built += 1;
            widget::Space::new().into()
        });
        assert_eq!(built, 0);
        assert!(vl.slots.is_empty());
        assert_eq!(vl.pending_update(None, 0.0, 320.0), None);
        assert_eq!(vl.pending_update(None, 50.0, 320.0), None);

        // Shrinking from non-empty to empty clears slots cleanly.
        let _ = step_scroll(&mut state, &mut pool, 50, 40.0, 400.0, 320.0);
        assert!(!pool.slots().is_empty());
        assert_eq!(pool.sync(state.range(0), state.pool_len()), 0);
        assert!(pool.slots().is_empty());
    }

    #[test]
    fn reveal_offset_uses_live_metrics_without_messages() {
        let state = State::new(8);
        state.metrics.set(Metrics { offset: 120.0, viewport_height: 320.0, content_height: 4000.0 });
        // Row 5 spans 200..240: fully inside 120..440 -> None.
        assert_eq!(state.reveal_offset(5, 40.0, 0.0, 0.0), None);
        // Row 2 spans 80..120: above 120 -> scrolls up to 80.
        assert_eq!(state.reveal_offset(2, 40.0, 0.0, 0.0), Some(80.0));
        // Row 12 spans 480..520: below 440 -> scrolls down to 520 - 320 = 200.
        assert_eq!(state.reveal_offset(12, 40.0, 0.0, 0.0), Some(200.0));
    }

    #[test]
    fn virtual_list_widget_builds_only_visible_slice_into_ring_slots() {
        let mut state = State::new(6).with_slack(1);
        state.apply(Update { range: Range { start: 10, end: 19 }, pool_len: 11 });
        let mut built_rows = Vec::new();
        let vl: VirtualList<'_, Update> = virtual_list(&state, 1000, 36.0, |u| u, |row| {
            built_rows.push(row);
            widget::Space::new().into()
        })
        .spacing(4.0)
        .padding_top(12.0);

        // Only 9 rows built out of 1000!
        assert_eq!(built_rows, (10..19).collect::<Vec<_>>());
        assert_eq!(vl.slots.len(), 11);
        for row in 10..19 {
            assert_eq!(vl.slots[slot_of(row, 11)].row, Some(row));
        }
        // Vacant slots have row == None.
        assert_eq!(vl.slots[slot_of(19, 11)].row, None);
        assert_eq!(vl.slots[slot_of(20, 11)].row, None);
        // Total height accounts for all 1000 rows + spacing + padding.
        assert_eq!(vl.total_h(), 12.0 + 1000.0 * 36.0 + 999.0 * 4.0);
        assert_eq!(vl.row_y(10), 12.0 + 10.0 * 40.0);
        // Pending update is None for sub-row offsets inside row 11, Some once row 12 enters.
        assert_eq!(vl.pending_update(None, 12.0 + 11.0 * 40.0, 240.0), None);
        assert_eq!(vl.pending_update(None, 12.0 + 11.0 * 40.0 + 25.0, 240.0), None);
        let next = vl.pending_update(None, 12.0 + 12.0 * 40.0, 240.0).expect("new row entered");
        assert_eq!(next.range, Range { start: 11, end: 20 });
        assert_eq!(next.pool_len, 11);
    }

    #[derive(Debug, Default)]
    struct RowState {
        touched: bool,
    }

    struct StatefulRow;

    impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for StatefulRow {
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<RowState>()
        }

        fn state(&self) -> tree::State {
            tree::State::new(RowState::default())
        }

        fn size(&self) -> Size<Length> {
            Size::new(Length::Fill, Length::Fixed(40.0))
        }

        fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
            layout::Node::new(limits.max())
        }

        fn draw(
            &self,
            _tree: &Tree,
            _renderer: &mut cosmic::Renderer,
            _theme: &cosmic::Theme,
            _style: &renderer::Style,
            _layout: Layout<'_>,
            _cursor: mouse::Cursor,
            _viewport: &Rectangle,
        ) {
        }
    }

    #[test]
    fn slot_reassigned_to_new_row_resets_state_while_unchanged_rows_keep_state() {
        let mut state = State::new(8).with_slack(2);
        let pool_len = 20;
        state.apply(Update { range: Range { start: 0, end: 11 }, pool_len });
        let el1: Element<'_, Update> = virtual_list(&state, 100, 40.0, |u| u, |_| Element::new(StatefulRow)).into();
        let mut tree = Tree::new(&el1);

        // Mutate state in row 3 (slot 3) and row 5 (slot 5).
        tree.children[slot_of(3, pool_len)].state.downcast_mut::<RowState>().touched = true;
        tree.children[slot_of(5, pool_len)].state.downcast_mut::<RowState>().touched = true;

        // Scroll 1 row (1..12): rows 3 and 5 stay in their slots and MUST keep state;
        // newly entered row 11 gets fresh state.
        state.apply(Update { range: Range { start: 1, end: 12 }, pool_len });
        let mut vl2: VirtualList<'_, Update> = virtual_list(&state, 100, 40.0, |u| u, |_| Element::new(StatefulRow));
        vl2.diff(&mut tree);
        assert!(tree.children[slot_of(3, pool_len)].state.downcast_ref::<RowState>().touched);
        assert!(tree.children[slot_of(5, pool_len)].state.downcast_ref::<RowState>().touched);
        assert!(!tree.children[slot_of(11, pool_len)].state.downcast_ref::<RowState>().touched);

        // Jump to 20..31: row 23 lands on slot 3 (`23 % 20 == 3`, same slot as old row 3!).
        // State MUST be reset via Tree::new so row 23 never inherits row 3's state.
        state.apply(Update { range: Range { start: 20, end: 31 }, pool_len });
        let mut vl3: VirtualList<'_, Update> = virtual_list(&state, 100, 40.0, |u| u, |_| Element::new(StatefulRow));
        vl3.diff(&mut tree);
        assert!(
            !tree.children[slot_of(23, pool_len)].state.downcast_ref::<RowState>().touched,
            "row 23 reusing slot 3 must not inherit row 3's state"
        );
        assert!(
            !tree.children[slot_of(25, pool_len)].state.downcast_ref::<RowState>().touched,
            "row 25 reusing slot 5 must not inherit row 5's state"
        );

        // `State::reset()` (filter/category change back to top) also clears slot state
        // even when row 0 lands in slot 0 again.
        state.reset();
        let mut vl4: VirtualList<'_, Update> = virtual_list(&state, 100, 40.0, |u| u, |_| Element::new(StatefulRow));
        vl4.diff(&mut tree);
        tree.children[slot_of(0, state.pool_len())].state.downcast_mut::<RowState>().touched = true;
        state.reset();
        let mut vl5: VirtualList<'_, Update> = virtual_list(&state, 100, 40.0, |u| u, |_| Element::new(StatefulRow));
        vl5.diff(&mut tree);
        assert!(
            !tree.children[slot_of(0, state.pool_len())].state.downcast_ref::<RowState>().touched,
            "reset() must clear slot state across list replacements"
        );
    }
}
