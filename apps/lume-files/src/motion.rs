// SPDX-License-Identifier: GPL-3.0-only
//! What moves in a tab besides the tree (that is `tab.rs`'s): the folder's
//! rows cascading in when it opens, the grid/list crossfade, the hover
//! colour, and the rename field opening. All of it is drawn through
//! libcosmic's `widget::motion` (opacity, offset, scale in the drawing only:
//! layout and input stay put, so nothing jumps when a motion ends).
//!
//! Each motion is a start instant or a few `Tween`s; `running` says whether
//! any still moves (the app asks for frames only then) and `prune` drops the
//! finished ones, so at rest there is nothing here and no frame is drawn.

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::widget::{Operation, Tree, tree};
use cosmic::iced::advanced::{Clipboard, Layout, Renderer as _, Shell, Widget, layout, mouse, overlay, renderer};
use cosmic::iced::{Background, Border, Color, Event, Length, Rectangle, Size, Vector, window};

use crate::Message;
use crate::anim::{self, Tween};
use crate::layout::View;

/// Rows (or grid rows) that cascade in; the ones past them come in at once.
pub const CASCADE_ROWS: usize = 24;
/// The step between two rows of the cascade, ms.
pub const CASCADE_STEP_MS: u64 = 14;
/// How far a row rises into place while it fades in, px.
const CASCADE_RISE: f32 = 8.0;
/// The hover tint at its full, as `ItemHighlight` paints it.
pub const HOVER_ALPHA: f32 = 0.05;

#[derive(Default)]
pub struct TabMotion {
    /// The next scan that lands opens a folder: cascade its rows in.
    pub cascade_next: bool,
    /// When the folder's rows started cascading in.
    cascade: Option<Instant>,
    /// The view switched away from, its scroll offset, and when.
    switch: Option<(View, f32, Instant)>,
}

impl TabMotion {
    /// A new tab: its first folder cascades in.
    pub fn new() -> Self {
        Self { cascade_next: true, ..Self::default() }
    }

    /// A scan landed: start the cascade if it opened a folder.
    pub fn scanned(&mut self) {
        if std::mem::take(&mut self.cascade_next) && anim::enabled() {
            self.cascade = Some(Instant::now());
        }
    }

    /// The folder is being left: nothing of the old one keeps moving.
    pub fn reset(&mut self) {
        self.cascade_next = true;
        self.cascade = None;
        self.switch = None;
    }

    /// Grid and list swap: the old one fades out over the new one fading in.
    pub fn switched(&mut self, from: View, scroll_y: f32) {
        if anim::enabled() && anim::VIEW_SWITCH != anim::ViewSwitch::Instant {
            self.switch = Some((from, scroll_y, Instant::now()));
        }
    }

    /// Opacity and rise of the `k`-th row on screen while the folder's rows
    /// cascade in; `None` once it is in place.
    pub fn cascade_at(&self, k: usize, now: Instant) -> Option<(f32, f32)> {
        let start = self.cascade?;
        if k >= CASCADE_ROWS {
            return None;
        }
        let tween = Tween::at(start, 0.0, 1.0, anim::SLOW, anim::ease::out_cubic)
            .delayed(k as u64 * CASCADE_STEP_MS);
        if tween.done(now) {
            return None;
        }
        let p = tween.value(now);
        Some((p, (1.0 - p) * CASCADE_RISE))
    }

    /// The swap ([`anim::VIEW_SWITCH`]): the view being left, its scroll
    /// offset, how far the new one has come in and the old one gone (0 to 1).
    pub fn switch_at(&self, now: Instant) -> Option<(View, f32, f32, f32)> {
        let (from, scroll_y, start) = self.switch?;
        let how = anim::VIEW_SWITCH;
        let t = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
        let ms = how.ms() as f32;
        (t < ms).then(|| {
            let inn = how.ease((t / ms).clamp(0.0, 1.0));
            let out = anim::ease::in_quad((t / (0.7 * ms)).clamp(0.0, 1.0));
            (from, scroll_y, inn, out)
        })
    }

    pub fn running(&self, now: Instant) -> bool {
        self.cascade.is_some_and(|start| now < cascade_end(start)) || self.switch.is_some()
    }

    pub fn prune(&mut self, now: Instant) {
        if self.cascade.is_some_and(|start| now >= cascade_end(start)) {
            self.cascade = None;
        }
        if self.switch_at(now).is_none() {
            self.switch = None;
        }
    }
}

fn cascade_end(start: Instant) -> Instant {
    start + Duration::from_millis(anim::SLOW + CASCADE_ROWS as u64 * CASCADE_STEP_MS)
}

/// `content` drawn at `opacity`, `rise` px below its place.
pub fn fade_rise<'a>(content: impl Into<Element<'a, Message>>, opacity: f32, rise: f32) -> Element<'a, Message> {
    cosmic::widget::motion(content.into()).opacity(opacity).passing(opacity < 0.999).offset(Vector::new(0.0, rise)).into()
}

/// `content` drawn at `opacity` and `scale` around its center.
pub fn fade_scale<'a>(content: impl Into<Element<'a, Message>>, opacity: f32, scale: f32) -> Element<'a, Message> {
    cosmic::widget::motion(content.into()).opacity(opacity).passing(opacity < 0.999).scale(scale).into()
}

/// The view being left during the grid/list crossfade: drawn faded and
/// scrolled where it was, deaf to input (the new view, drawn over it, gets
/// every event) and invisible to widget operations (its rename field must
/// not take the focus of the new one's).
#[allow(dead_code)]
pub struct Ghost<'a> {
    content: Element<'a, Message>,
    scroll_y: f32,
    opacity: f32,
    height: Length,
}

impl<'a> Ghost<'a> {
    pub fn new(content: impl Into<Element<'a, Message>>, scroll_y: f32, opacity: f32) -> Self {
        Self { content: content.into(), scroll_y, opacity: opacity.clamp(0.0, 1.0), height: Length::Fill }
    }

    /// `Shrink` for a part that keeps its own height (the list's header).
    pub fn height(mut self, height: Length) -> Self {
        self.height = height;
        self
    }
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for Ghost<'_> {
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&mut self, tree: &mut Tree) {
        self.content.as_widget_mut().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, self.height)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        // Laid out as a scrollable lays out its content: as tall as it wants.
        let unbounded = layout::Limits::new(Size::ZERO, Size::new(limits.max().width, f32::INFINITY));
        let child = self.content.as_widget_mut().layout(tree, renderer, &unbounded);
        let size = limits.resolve(Length::Fill, self.height, child.size());
        layout::Node::with_children(size, vec![child])
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        // On its way out, and the new view over it: nothing in it can be used.
        let _ = (layout, tree, cursor);
        cosmic::iced_accessibility::A11yTree::default()
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        if self.opacity <= 0.001 {
            return;
        }
        let Some(child) = layout.children().next() else {
            return;
        };
        let bounds = layout.bounds();
        // What is on screen, in the content's own (unscrolled) coordinates.
        let seen = Rectangle { y: bounds.y + self.scroll_y, ..bounds };
        renderer.with_layer(bounds, |renderer| {
            renderer.with_opacity(self.opacity, |renderer| {
                renderer.with_translation(Vector::new(0.0, -self.scroll_y), |renderer| {
                    self.content.as_widget().draw(
                        tree,
                        renderer,
                        theme,
                        style,
                        child,
                        mouse::Cursor::Unavailable,
                        &seen,
                    );
                });
            });
        });
    }
}

impl<'a> From<Ghost<'a>> for Element<'a, Message> {
    fn from(ghost: Ghost<'a>) -> Self {
        Element::new(ghost)
    }
}

/// Where the sidebar's selection plate is and where it slides from: indices
/// of the sidebar column's children (see `places::active_row`).
#[derive(Default)]
pub struct PlateMotion {
    from: Option<usize>,
    to: Option<usize>,
    start: Option<Instant>,
}

impl PlateMotion {
    /// The current place's row is now `to`: slide there from where the plate is.
    pub fn sync(&mut self, to: Option<usize>) {
        if to == self.to {
            return;
        }
        // Retargeted mid-slide: it goes on from the row it was heading to.
        self.from = self.to;
        self.to = to;
        self.start = (anim::enabled() && self.from.is_some()).then(Instant::now);
    }

    fn tween(start: Instant) -> Tween {
        Tween::at(start, 0.0, 1.0, anim::BASE, anim::ease::out_cubic)
    }

    pub fn running(&self, now: Instant) -> bool {
        self.start.is_some_and(|s| !Self::tween(s).done(now))
    }

    pub fn prune(&mut self, now: Instant) {
        if !self.running(now) {
            self.start = None;
        }
    }

    /// The plate as `plate` draws it: from row, to row, progress.
    pub fn at(&self, now: Instant) -> (Option<usize>, Option<usize>, f32) {
        match self.start {
            Some(start) => (self.from, self.to, Self::tween(start).value(now)),
            None => (None, self.to, 1.0),
        }
    }
}

/// A column drawn over the selection plate: a rounded tint behind the child
/// `to`, slid in from behind the child `from` (`p` from 0 to 1), faded in
/// when there was none and out when there is none. Layout and input are the
/// column's own.
pub struct Plate<'a> {
    content: Element<'a, Message>,
    from: Option<usize>,
    to: Option<usize>,
    p: f32,
    radius: f32,
}

impl<'a> Plate<'a> {
    pub fn new(content: impl Into<Element<'a, Message>>, (from, to, p): (Option<usize>, Option<usize>, f32)) -> Self {
        Self { content: content.into(), from, to, p, radius: lume_ui::tokens::RADIUS_SELECTION }
    }

    /// The plate's corners.
    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for Plate<'_> {
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&mut self, tree: &mut Tree) {
        self.content.as_widget_mut().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, tree, cursor)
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
        let row = |i: Option<usize>| i.and_then(|i| layout.children().nth(i)).map(|l| l.bounds());
        let (rect, fade) = match (row(self.from), row(self.to)) {
            (Some(a), Some(b)) => {
                let lerp = |x: f32, y: f32| x + (y - x) * self.p;
                let r = Rectangle {
                    x: lerp(a.x, b.x),
                    y: lerp(a.y, b.y),
                    width: lerp(a.width, b.width),
                    height: lerp(a.height, b.height),
                };
                (Some(r), 1.0)
            }
            (None, Some(b)) => (Some(b), self.p),
            (Some(a), None) => (Some(a), 1.0 - self.p),
            (None, None) => (None, 0.0),
        };
        if let Some(bounds) = rect
            && fade > 0.0
        {
            if crate::look::nevoa() {
                let border = cosmic::iced::Border { radius: self.radius.into(), ..Default::default() };
                renderer.fill_quad(renderer::Quad { bounds, border, ..Default::default() }, crate::look::place_plate(fade));
                self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
                return;
            }
            // macOS Tahoe Finder sidebar highlight: soft neutral grey pill (icon + label take accent).
            let dark = theme.cosmic().is_dark;
            let color = if dark {
                cosmic::iced::Color::from_rgba(1.0, 1.0, 1.0, 0.12 * fade)
            } else {
                cosmic::iced::Color::from_rgba(0.059, 0.090, 0.165, 0.08 * fade)
            };
            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    border: cosmic::iced::Border { radius: self.radius.into(), ..Default::default() },
                    ..Default::default()
                },
                color,
            );
        }
        self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut DndDestinationRectangles,
    ) {
        self.content.as_widget().drag_destinations(tree, layout, renderer, dnd_rectangles);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, Message, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }
}

impl<'a> From<Plate<'a>> for Element<'a, Message> {
    fn from(plate: Plate<'a>) -> Self {
        Element::new(plate)
    }
}

/// Per-item hover fade state kept in the widget tree so pointer motion over
/// rows/cells animates locally with zero `App::update` / `App::view` rebuilds.
#[derive(Debug, Default)]
pub struct HighlightState {
    scope: (u64, u64),
    hovered: bool,
    tween: Option<Tween>,
}

impl HighlightState {
    pub fn sync_scope(&mut self, scope: (u64, u64)) {
        if self.scope != scope {
            self.scope = scope;
            self.hovered = false;
            self.tween = None;
        }
    }

    pub fn needs_step(&self, over: bool, selected: bool, locked: bool) -> bool {
        let over = over && !locked;
        if selected {
            self.tween.is_some() || self.hovered != over
        } else {
            self.hovered != over || self.tween.is_some()
        }
    }

    /// Advances hover state for `over` (pointer inside visible item bounds).
    /// Returns `true` when another frame must be drawn.
    pub fn step(&mut self, over: bool, selected: bool, locked: bool, now: Instant) -> bool {
        let over = over && !locked;
        if selected {
            self.tween = None;
            self.hovered = over;
            return false;
        }
        if over != self.hovered {
            let current = self.hover_value(now);
            self.hovered = over;
            let target = if over { 1.0 } else { 0.0 };
            self.tween = (anim::enabled() && (current - target).abs() > f32::EPSILON)
                .then(|| Tween::at(now, current, target, anim::QUICK, anim::ease::linear));
            return true;
        }
        if let Some(tween) = &self.tween {
            if tween.done(now) {
                self.tween = None;
            }
            return true;
        }
        false
    }

    fn hover_value(&self, now: Instant) -> f32 {
        match &self.tween {
            Some(tween) => tween.value(now),
            None if self.hovered => 1.0,
            None => 0.0,
        }
    }

    #[cfg(test)]
    pub fn hover_alpha(&self, now: Instant) -> f32 {
        self.hover_value(now) * HOVER_ALPHA
    }

    fn hover_alpha_now(&self) -> f32 {
        match &self.tween {
            Some(tween) => tween.value(Instant::now()) * HOVER_ALPHA,
            None if self.hovered => HOVER_ALPHA,
            None => 0.0,
        }
    }
}

/// Paints a list row's or grid cell's selection/hover highlight directly in the
/// widget tree (`fill_quad`, no extra GPU layer and no `Message` on hover).
pub struct ItemHighlight<'a> {
    content: Element<'a, Message>,
    scope: (u64, u64),
    selected: bool,
    locked: bool,
    radius: f32,
}

pub fn item_highlight<'a>(
    content: impl Into<Element<'a, Message>>,
    scope: (u64, u64),
    selected: bool,
    locked: bool,
    radius: f32,
) -> Element<'a, Message> {
    Element::new(ItemHighlight {
        content: content.into(),
        scope,
        selected,
        locked,
        radius,
    })
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for ItemHighlight<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<HighlightState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(HighlightState::default())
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

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let child = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(child.size(), vec![child])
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
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let Some(child_layout) = layout.children().next() else {
            return;
        };
        let state = tree.state.downcast_mut::<HighlightState>();
        state.sync_scope(self.scope);
        // In the new look what is chosen tells the pointer is on it too.
        let still = self.selected && !crate::look::nevoa();

        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            child_layout.with_virtual_offset(layout.virtual_offset()),
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );

        let bounds = layout.bounds();
        let cursor_over = || {
            !self.locked
                && cursor.is_over(bounds)
                && bounds.intersection(viewport).is_some_and(|c| cursor.is_over(c))
        };
        let needs_redraw = match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                let over = cursor_over();
                state.needs_step(over, still, self.locked)
                    && state.step(over, still, self.locked, *now)
            }
            Event::Mouse(
                mouse::Event::CursorMoved { .. }
                | mouse::Event::CursorEntered
                | mouse::Event::WheelScrolled { .. },
            ) => {
                let over = cursor_over();
                state.needs_step(over, still, self.locked)
                    && state.step(over, still, self.locked, Instant::now())
            }
            Event::Mouse(mouse::Event::CursorLeft) | Event::Window(window::Event::Unfocused) => {
                state.needs_step(false, still, self.locked)
                    && state.step(false, still, self.locked, Instant::now())
            }
            _ => false,
        };
        if needs_redraw {
            shell.request_redraw();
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
        let Some(at) = layout.children().next().map(|at| at.with_virtual_offset(layout.virtual_offset())) else {
            return cosmic::iced_accessibility::A11yTree::unsaid();
        };
        let mut inside = self.content.as_widget().a11y_nodes(at, &tree.children[0], cursor);
        for item in inside.root_mut() {
            item.node_mut().set_selected(self.selected);
        }
        inside
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        if let Some(at) = layout.children().next().map(|at| at.with_virtual_offset(layout.virtual_offset())) {
            self.content.as_widget().a11y_covers(at, &tree.children[0], out);
        }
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
        let bounds = layout.bounds();
        if !viewport.intersects(&bounds) {
            return;
        }
        let Some(child_layout) = layout.children().next() else {
            return;
        };
        let state = tree.state.downcast_ref::<HighlightState>();
        let bg = if self.selected {
            let mut c: Color = theme.cosmic().accent_color().into();
            c.a = if theme.cosmic().is_dark { 0.28 } else { 0.24 };
            Some(c)
        } else if state.scope == self.scope {
            let alpha = state.hover_alpha_now();
            (alpha > 0.0).then(|| {
                let mut c: Color = theme.cosmic().on_bg_color().into();
                c.a = alpha;
                c
            })
        } else {
            None
        };
        if crate::look::nevoa() {
            let hover = if state.scope == self.scope { state.hover_alpha_now() / HOVER_ALPHA } else { 0.0 };
            if let Some((fill, border)) = crate::look::item(self.selected, hover) {
                renderer.fill_quad(
                    renderer::Quad { bounds, border, snap: true, ..renderer::Quad::default() },
                    Background::Color(fill),
                );
            }
        } else if let Some(color) = bg {
            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    border: Border { radius: self.radius.into(), ..Default::default() },
                    snap: true,
                    ..renderer::Quad::default()
                },
                Background::Color(color),
            );
        }
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            child_layout.with_virtual_offset(layout.virtual_offset()),
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, cosmic::Theme, cosmic::Renderer>> {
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
    fn highlight_fades_in_settles_and_fades_out() {
        let mut s = HighlightState::default();
        s.sync_scope((1, 1));
        let t0 = Instant::now();

        assert_eq!(s.hover_alpha(t0), 0.0);
        assert!(!s.needs_step(false, false, false));

        // Pointer enters: requests redraw and starts linear fade from 0 to HOVER_ALPHA.
        assert!(s.step(true, false, false, t0));
        if anim::enabled() {
            let mid = t0 + Duration::from_millis(anim::QUICK / 2);
            let a_mid = s.hover_alpha(mid);
            assert!(a_mid > 0.0 && a_mid < HOVER_ALPHA, "mid-fade alpha was {a_mid}");
            assert!(s.step(true, false, false, mid));

            let end = t0 + Duration::from_millis(anim::QUICK + 5);
            assert!((s.hover_alpha(end) - HOVER_ALPHA).abs() < 1e-4);
            // Final tick clears the finished tween and draws the settled frame.
            assert!(s.step(true, false, false, end));
            // Subsequent ticks while still hovered request zero redraws.
            assert!(!s.needs_step(true, false, false));
            assert!(!s.step(true, false, false, end + Duration::from_millis(16)));
        }

        // Pointer leaves: fades back down to 0 and stops requesting redraws once done.
        let t1 = t0 + Duration::from_millis(anim::QUICK + 50);
        assert!(s.step(false, false, false, t1));
        let end_out = t1 + Duration::from_millis(anim::QUICK + 5);
        assert_eq!(s.hover_alpha(end_out), 0.0);
        if anim::enabled() {
            assert!(s.step(false, false, false, end_out));
        }
        assert!(!s.needs_step(false, false, false));
    }

    #[test]
    fn highlight_respects_selected_locked_and_scope_reset() {
        let mut s = HighlightState::default();
        s.sync_scope((1, 1));
        let t0 = Instant::now();

        assert!(s.step(true, false, false, t0));
        // Locking (context menu / dialog) clears hover.
        let t1 = t0 + Duration::from_millis(anim::QUICK + 5);
        assert!(s.step(true, false, true, t1));
        let t2 = t1 + Duration::from_millis(anim::QUICK + 5);
        assert_eq!(s.hover_alpha(t2), 0.0);

        // Selection suppresses hover tween redraws.
        assert!(!s.step(true, true, false, t2));
        assert!(!s.needs_step(true, true, false));

        // Folder / tab change resets stale hover immediately.
        s.sync_scope((1, 2));
        assert_eq!(s.hover_alpha(t2), 0.0);
        assert!(!s.needs_step(false, false, false));
    }
}
