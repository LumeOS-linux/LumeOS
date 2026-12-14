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
use cosmic::iced::advanced::widget::{Tree, tree};
use cosmic::iced::advanced::{Layout, Renderer as _, Widget, layout, mouse, renderer};
use cosmic::iced::{Length, Rectangle, Size, Vector};

use crate::Message;
use crate::anim::{self, Tween};
use crate::layout::View;

/// Rows (or grid rows) that cascade in; the ones past them come in at once.
pub const CASCADE_ROWS: usize = 24;
/// The step between two rows of the cascade, ms.
pub const CASCADE_STEP_MS: u64 = 14;
/// How far a row rises into place while it fades in, px.
const CASCADE_RISE: f32 = 8.0;
/// The hover tint at its full, as `item_class` paints it.
pub const HOVER_ALPHA: f32 = 0.05;

#[derive(Default)]
pub struct TabMotion {
    /// The next scan that lands opens a folder: cascade its rows in.
    pub cascade_next: bool,
    /// When the folder's rows started cascading in.
    cascade: Option<Instant>,
    /// The view switched away from, its scroll offset, and when.
    switch: Option<(View, f32, Instant)>,
    /// Rows fading their hover in (to 1) or out (to 0), by position.
    hover: Vec<(usize, Tween)>,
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
        self.hover.clear();
    }

    /// The folder is being left: nothing of the old one keeps moving.
    pub fn reset(&mut self) {
        self.cascade_next = true;
        self.cascade = None;
        self.switch = None;
        self.hover.clear();
    }

    /// Grid and list swap: the old one fades out over the new one fading in.
    pub fn switched(&mut self, from: View, scroll_y: f32) {
        if anim::enabled() && anim::VIEW_SWITCH != anim::ViewSwitch::Instant {
            self.switch = Some((from, scroll_y, Instant::now()));
        }
    }

    /// The pointer came on (`on`) or left the row at `pos`.
    pub fn hover(&mut self, pos: usize, on: bool) {
        let now = Instant::now();
        let from = self.hover_value(pos, now);
        self.hover.retain(|(p, _)| *p != pos);
        let to = if on { 1.0 } else { 0.0 };
        if from != to {
            self.hover.push((pos, Tween::new(from, to, anim::QUICK, anim::ease::linear)));
        } else if on {
            // Already there (no motion): kept as a finished tween.
            self.hover.push((pos, Tween::at(now - Duration::from_secs(1), 1.0, 1.0, 0, anim::ease::linear)));
        }
    }

    /// The pointer left the window: every hover fades out.
    pub fn hover_clear(&mut self) {
        let lit: Vec<usize> = self.hover.iter().map(|(p, _)| *p).collect();
        for pos in lit {
            self.hover(pos, false);
        }
    }

    fn hover_value(&self, pos: usize, now: Instant) -> f32 {
        self.hover.iter().find(|(p, _)| *p == pos).map_or(0.0, |(_, t)| t.value(now))
    }

    /// The hover tint of the row at `pos`, as an alpha for `item_class`.
    pub fn hover_alpha(&self, pos: usize, now: Instant) -> f32 {
        self.hover_value(pos, now) * HOVER_ALPHA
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
        self.cascade.is_some_and(|start| now < cascade_end(start))
            || self.switch.is_some()
            || self.hover.iter().any(|(_, t)| !t.done(now))
    }

    pub fn prune(&mut self, now: Instant) {
        if self.cascade.is_some_and(|start| now >= cascade_end(start)) {
            self.cascade = None;
        }
        if self.switch_at(now).is_none() {
            self.switch = None;
        }
        // A row whose hover faded out is forgotten; a lit one stays.
        self.hover.retain(|(_, t)| !(t.done(now) && t.target() == 0.0));
    }
}

fn cascade_end(start: Instant) -> Instant {
    start + Duration::from_millis(anim::SLOW + CASCADE_ROWS as u64 * CASCADE_STEP_MS)
}

/// `content` drawn at `opacity`, `rise` px below its place.
pub fn fade_rise<'a>(content: impl Into<Element<'a, Message>>, opacity: f32, rise: f32) -> Element<'a, Message> {
    cosmic::widget::motion(content.into()).opacity(opacity).offset(Vector::new(0.0, rise)).into()
}

/// `content` drawn at `opacity` and `scale` around its center.
pub fn fade_scale<'a>(content: impl Into<Element<'a, Message>>, opacity: f32, scale: f32) -> Element<'a, Message> {
    cosmic::widget::motion(content.into()).opacity(opacity).scale(scale).into()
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
