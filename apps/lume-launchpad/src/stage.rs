// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Launchpad is drawn on: the layers it comes in and goes out with,
//! the strip its pages slide on, and the stage an open folder stands on.
//!
//! Like the tiles, these move only what is drawn and drive their own frames;
//! the app hears from them once, when something is gone for good.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use cosmic::Element;
use cosmic::iced::core::widget::{Operation, Tree, operation, tree};
use cosmic::iced::core::{
    Clipboard, Layout, Renderer as _, Shell, Widget, layout, overlay, renderer,
};
use cosmic::iced::{
    Background, Border, Color, Event, Length, Point, Rectangle, Shadow, Size, Vector, keyboard, mouse, touch, window,
};

use lume_ui::palette::FrameColors;

use crate::Message;
use crate::motion::{Entrance, FolderMotion};
use crate::pager::Pager;
use crate::tile::{ICON_RADIUS, faded, mix, moved};

// ---------------------------------------------------------------------------
// The Launchpad's own layers
// ---------------------------------------------------------------------------

/// Which of the two layers an [`EntranceLayer`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerKind {
    /// The veil over the blur, edge to edge.
    Glass,
    /// Everything on it. The topmost, so it hears each frame first: it is
    /// the one that moves the clock.
    Content,
}

/// Fades one of the Launchpad's layers with its [`Entrance`], and takes no
/// input while it goes out. Costs nothing at rest.
pub struct EntranceLayer<'a> {
    content: Element<'a, Message>,
    entrance: Rc<Entrance>,
    kind: LayerKind,
    laid_out_for: Option<Option<Size>>,
}

impl<'a> EntranceLayer<'a> {
    pub fn new(content: impl Into<Element<'a, Message>>, entrance: Rc<Entrance>, kind: LayerKind) -> Self {
        Self { content: content.into(), entrance, kind, laid_out_for: None }
    }

    /// The surface this view was made for, if its size is known at all. On any
    /// other the app is told before the frame is drawn, and makes the view
    /// again: not one frame shows the grid of another display.
    pub fn laid_out_for(mut self, surface: Option<Size>) -> Self {
        self.laid_out_for = Some(surface);
        self
    }
}

/// Parked surfaces are 1 x 1, and one not configured yet has no size.
const LEAST_SURFACE: f32 = 100.0;

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for EntranceLayer<'_> {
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

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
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
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            if self.kind == LayerKind::Content {
                let size = layout.bounds().size();
                if self.laid_out_for.is_some_and(|known| known != Some(size))
                    && size.width > LEAST_SURFACE
                    && size.height > LEAST_SURFACE
                {
                    shell.publish(Message::Surface(size));
                }
                if self.entrance.tick(*now) {
                    shell.request_redraw();
                }
                if self.entrance.take_gone() {
                    shell.publish(Message::Hidden);
                }
            }
        } else if self.entrance.is_closing() {
            return;
        }
        self.content
            .as_widget_mut()
            .update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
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
        self.entrance.set_center(layout.bounds().center());
        let opacity = match self.kind {
            LayerKind::Glass => self.entrance.veil(),
            LayerKind::Content => self.entrance.content(),
        };
        faded(renderer, opacity, |renderer| {
            self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }
}

impl<'a> From<EntranceLayer<'a>> for Element<'a, Message> {
    fn from(layer: EntranceLayer<'a>) -> Self {
        Element::new(layer)
    }
}

// ---------------------------------------------------------------------------
// The veil
// ---------------------------------------------------------------------------

/// The veil's colors, top to bottom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VeilPaint {
    pub top: Color,
    pub middle: Color,
    pub bottom: Color,
}

impl VeilPaint {
    /// The middle, the way a surface is cleared: its color times its alpha.
    pub fn ground(&self) -> Color {
        let Color { r, g, b, a } = self.middle;
        Color { r: r * a, g: g * a, b: b * a, a }
    }

    /// What over the middle gives `edge`, whose color is the middle's unless
    /// both are opaque.
    fn over_middle(&self, edge: Color) -> Color {
        let rest = 1.0 - self.middle.a;
        Color { a: if rest > 0.001 { ((edge.a - self.middle.a) / rest).clamp(0.0, 1.0) } else { 1.0 }, ..edge }
    }

    /// `part` of the way from the middle to `edge`.
    fn towards(&self, edge: Color, part: f32) -> Color {
        let mix = |m: f32, e: f32| m + (e - m) * part;
        let m = self.middle;
        Color { r: mix(m.r, edge.r), g: mix(m.g, edge.g), b: mix(m.b, edge.b), a: mix(m.a, edge.a) }
    }

    /// How many shades an 8-bit surface has between the middle and `edge`.
    fn shades(&self, edge: Color) -> u32 {
        let m = self.middle;
        let apart = [
            edge.r * edge.a - m.r * m.a,
            edge.g * edge.a - m.g * m.a,
            edge.b * edge.a - m.b * m.a,
            edge.a - m.a,
        ];
        (apart.into_iter().fold(0.0f32, |most, by| most.max(by.abs())) * 255.0).round() as u32
    }
}

/// The veil over the blur, edge to edge: a little denser towards the top and
/// the bottom.
///
/// It is the one thing as big as the screen and lies under every frame of a
/// slide or a hover, so how it is drawn is most of what a frame costs. Its
/// plain part is free as the color the surface is cleared with
/// ([`VeilPaint::ground`]). Between that and its edges there are some fifteen
/// shades an 8-bit surface can hold: a strip of each is the same picture as a
/// gradient, and a surface of plain strips stays compressed in the GPU's
/// memory, where one shaded pixel by pixel does not (2.5 ms a frame at 4K on
/// an integrated GPU, against 0.6).
pub struct Veil {
    paint: VeilPaint,
    on_ground: bool,
    /// Where it is not: the panels of the cards of the popups' material.
    holes: Vec<PartCard>,
}

impl Veil {
    /// `on_ground`: the surface is already cleared with its ground.
    pub fn new(paint: VeilPaint, on_ground: bool) -> Self {
        Self { paint, on_ground, holes: Vec::new() }
    }

    /// Not drawn over `holes`: the cards lume-comp gives its popups' glass,
    /// their corners rounded as they are ([`fill_around`]). The surface is
    /// then cleared with nothing, not with the ground.
    pub fn holes(mut self, holes: Vec<PartCard>) -> Self {
        self.holes = holes;
        self
    }

    /// The strips, on whole pixels of a display at `scale`. One shade each,
    /// next to each other.
    fn strips(&self, bounds: Rectangle, scale: f32) -> Vec<(Rectangle, Color)> {
        let paint = &self.paint;
        let half = bounds.height / 2.0;
        let snap = |y: f32| (y * scale).round() / scale;
        let strip = |from: f32, to: f32| {
            let (from, to) = (snap(from), snap(to));
            Rectangle { y: from, height: to - from, ..bounds }
        };
        let mut strips = Vec::new();
        let mut middle = (bounds.y, bounds.y + bounds.height);
        for (edge, y, down) in [(paint.top, bounds.y, 1.0), (paint.bottom, bounds.y + bounds.height, -1.0)] {
            let shades = paint.shades(edge);
            // From the edge to where shade `n` gives way to the next one.
            let end = |n: u32| y + down * half * (1.0 - (n as f32 - 0.5) / shades as f32).max(0.0);
            let mut from = y;
            for n in (1..=shades).rev() {
                let part = n as f32 / shades as f32;
                let color = if self.on_ground {
                    let dense = paint.over_middle(edge);
                    Color { a: dense.a * part, ..dense }
                } else {
                    paint.towards(edge, part)
                };
                strips.push((strip(from.min(end(n)), from.max(end(n))), color));
                from = end(n);
            }
            if down > 0.0 { middle.0 = from } else { middle.1 = from }
        }
        if !self.on_ground {
            strips.push((strip(middle.0, middle.1), paint.middle));
        }
        strips
    }
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for Veil {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        for (strip, color) in self.strips(layout.bounds(), style.scale_factor as f32) {
            fill_around(renderer, strip, color, &self.holes);
        }
    }
}

impl From<Veil> for Element<'_, Message> {
    fn from(veil: Veil) -> Self {
        Element::new(veil)
    }
}

// ---------------------------------------------------------------------------
// The parts of the popups' material
// ---------------------------------------------------------------------------
//
// An open folder and the context menu are cards of the popups' material
// (F70): lume-comp gives them its popups' glass, tint and tone
// (`set_material_region`, `lume_launchpad/part`) and the Launchpad's own
// glass, 1/16, to the rest. What the Launchpad draws under them would cover
// that glass: the veils are not drawn there, and the grid not under them.
//
// The glass is the card's panel exactly ([`PartCard`]): lume-comp draws the
// popups' glass where the part's region holds the panel, in the shape the
// panel has (its rounded corners, to the pixel), and the Launchpad's own glass
// wherever else in the region it has none. The region is in whole logical
// pixels, which at a fractional scale are not whole physical ones: the card is
// put where the panel's straight edges are whole pixels of both
// ([`snap_card`]), so that they are the region's, and only along the rounded
// corners does the region hold a little more than the panel
// ([`material_region`]). The veils and the grid keep to the panel itself, its
// corners rounded as it is ([`fill_around`], [`Uncovered`]).

/// A card of the popups' material, as lume-comp sees it: its panel, the card
/// one physical pixel in from its edge (`lume_ui::frame::FrameGeometry`'s
/// `inner`, inside the frame's line), with the panel's corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartCard {
    pub panel: Rectangle,
    pub radius: f32,
}

impl PartCard {
    /// The panel of the card drawn at `card` with corners of `radius`, at
    /// `scale`: where `lume_ui::frame` draws it.
    pub fn of(card: Rectangle, radius: f32, scale: f32) -> Self {
        let g = lume_ui::frame::FrameGeometry::new(card, radius, scale, false);
        PartCard { panel: g.inner, radius: g.inner_radius }
    }

    /// The panel's corners, each the square its arc is in, with the arc's
    /// centre: top left, top right, bottom right, bottom left.
    fn corners(&self) -> [(Rectangle, Point); 4] {
        let Rectangle { x, y, width, height } = self.panel;
        let r = self.radius.clamp(0.0, width.min(height) / 2.0);
        let (x1, y1) = (x + width, y + height);
        let square = |x: f32, y: f32| Rectangle::new(Point::new(x, y), Size::new(r, r));
        [
            (square(x, y), Point::new(x + r, y + r)),
            (square(x1 - r, y), Point::new(x1 - r, y + r)),
            (square(x1 - r, y1 - r), Point::new(x1 - r, y1 - r)),
            (square(x, y1 - r), Point::new(x + r, y1 - r)),
        ]
    }

    /// How far in from the panel's side its edge is at `depth` from its top
    /// (or bottom): 0 past the corners.
    fn inset(&self, depth: f32) -> f32 {
        let r = self.radius.clamp(0.0, self.panel.width.min(self.panel.height) / 2.0);
        if depth >= r {
            return 0.0;
        }
        let dy = r - depth.max(0.0);
        r - (r * r - dy * dy).max(0.0).sqrt()
    }
}

/// The physical pixel lume-comp draws the logical `v` on at `scale` (it
/// rounds a half away from zero), the card being on whole pixels of both.
fn on_pixel(v: f32, scale: f32) -> f32 {
    (f64::from(v) * f64::from(scale)).round() as f32
}

/// The fewest logical pixels that are a whole number of physical ones at
/// `scale` (2 at 1.5, 4 at 1.25): where a straight edge of the region is that
/// of the panel. 1 if none is near (the edges are then off by less than a
/// pixel).
fn grid_step(scale: f32) -> f32 {
    (1..=12)
        .map(|n| n as f32)
        .find(|n| (n * scale - (n * scale).round()).abs() < 1e-3)
        .unwrap_or(1.0)
}

/// `card` moved and sized by less than [`grid_step`] so that its panel
/// ([`PartCard::of`]) has its edges on whole logical pixels that are whole
/// physical pixels at `scale`: those lume-comp has the region's on.
pub fn snap_card(card: Rectangle, scale: f32) -> Rectangle {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let (step, px) = (grid_step(scale), 1.0 / scale);
    let snap = |v: f32| (v / step).round() * step;
    let (x0, y0) = (snap(card.x + px), snap(card.y + px));
    let x1 = snap(card.x + card.width - px).max(x0 + step);
    let y1 = snap(card.y + card.height - px).max(y0 + step);
    Rectangle::new(Point::new(x0 - px, y0 - px), Size::new(x1 - x0 + 2.0 * px, y1 - y0 + 2.0 * px))
}

/// The part of the surface made of the popups' material: the panels of
/// `cards`, in whole logical pixels, at `scale`. Their straight edges are the
/// panels' (with [`snap_card`]); along a rounded corner a row holds every
/// physical pixel the panel touches in it, and a little of what is beside it,
/// which lume-comp leaves to the Launchpad's own glass. None of the steps of a
/// region inside the panel: there the card was on the Launchpad's glass, under
/// its veil (the steps at the menu's corners, R-F70 VM).
pub fn material_region(cards: &[PartCard], scale: f32) -> Vec<Rectangle> {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let mut region = Vec::new();
    for card in cards {
        let p = card.panel;
        let (x0, y0) = (p.x.round(), p.y.round());
        let (x1, y1) = ((p.x + p.width).round(), (p.y + p.height).round());
        if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
            continue;
        }
        let r = card.radius.clamp(0.0, (x1 - x0).min(y1 - y0) / 2.0);
        let band = r.ceil();
        // Row `k` from the top or the bottom, as wide as the panel is where
        // it is widest in the physical rows lume-comp draws it on.
        let row = |k: f32, from_top: bool| -> (f32, f32) {
            // How deep into the panel the physical rows of logical row `k`
            // go: it is widest there.
            let depth = if from_top {
                on_pixel(y0 + k + 1.0, scale) - on_pixel(y0, scale)
            } else {
                on_pixel(y1, scale) - on_pixel(y1 - k - 1.0, scale)
            } / scale;
            let inset = card.inset(depth);
            // The first and the last physical pixel the panel touches there,
            // and the logical pixels lume-comp draws from and to around them.
            let first = ((x0 + inset) * scale + 1e-3).floor();
            let last = ((x1 - inset) * scale - 1e-3).ceil();
            let mut from = (x0 + inset).floor();
            while from > x0 && on_pixel(from, scale) > first {
                from -= 1.0;
            }
            let mut to = (x1 - inset).ceil();
            while to < x1 && on_pixel(to, scale) < last {
                to += 1.0;
            }
            (from, to)
        };
        let mut top: Vec<Rectangle> = Vec::new();
        let mut bottom: Vec<Rectangle> = Vec::new();
        for k in 0..band as usize {
            let k = k as f32;
            for (from_top, rows) in [(true, &mut top), (false, &mut bottom)] {
                let (l, r) = row(k, from_top);
                let y = if from_top { y0 + k } else { y1 - k - 1.0 };
                // Rows as wide as the one before go with it.
                match rows.last_mut() {
                    Some(last) if last.x == l && last.width == r - l => {
                        if from_top {
                            last.height += 1.0;
                        } else {
                            last.y = y;
                            last.height += 1.0;
                        }
                    }
                    _ => rows.push(Rectangle::new(Point::new(l, y), Size::new(r - l, 1.0))),
                }
            }
        }
        let middle = Rectangle::new(Point::new(x0, y0 + band), Size::new(x1 - x0, (y1 - y0 - 2.0 * band).max(0.0)));
        region.extend(top);
        if middle.height > 0.0 {
            region.push(middle);
        }
        region.extend(bottom.into_iter().rev());
    }
    region
}

/// Fills `area` with `color` but for the panels of `cards`, their corners
/// rounded as they are drawn: the veils around the cards of the popups'
/// material. A corner is a ring whose inside is the panel's arc, so that its
/// edge is smoothed as the panel's is, the other way round.
pub fn fill_around(renderer: &mut cosmic::Renderer, area: Rectangle, color: Color, cards: &[PartCard]) {
    let panels: Vec<Rectangle> = cards.iter().map(|card| card.panel).collect();
    for bounds in cut(area, &panels) {
        renderer.fill_quad(renderer::Quad { bounds, ..Default::default() }, Background::Color(color));
    }
    for (i, card) in cards.iter().enumerate() {
        // Not over another card's panel either (a menu over the folder).
        let others: Vec<Rectangle> = panels.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, p)| *p).collect();
        for (square, centre) in card.corners() {
            let Some(clip) = square.intersection(&area).filter(|c| c.width > 0.0 && c.height > 0.0) else {
                continue;
            };
            let r = square.width;
            // Wide enough to reach the corner of the square from the arc.
            let outer = 2.0 * r;
            for clip in cut(clip, &others) {
                renderer.with_layer(clip, |renderer| {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: Rectangle::new(
                                Point::new(centre.x - outer, centre.y - outer),
                                Size::new(2.0 * outer, 2.0 * outer),
                            ),
                            border: Border { radius: outer.into(), width: outer - r, color },
                            shadow: Shadow::default(),
                            snap: false,
                        },
                        Background::Color(Color::TRANSPARENT),
                    );
                });
            }
        }
    }
}

/// `viewport` but for the panels of `cards`, at `scale`: rectangles next to
/// each other. Around a rounded corner, rows of physical pixels that the
/// panel does not touch.
pub fn around(viewport: Rectangle, cards: &[PartCard], scale: f32) -> Vec<Rectangle> {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let px = 1.0 / scale;
    let panels: Vec<Rectangle> = cards.iter().map(|card| card.panel).collect();
    let mut pieces = cut(viewport, &panels);
    for (k, card) in cards.iter().enumerate() {
        // Not over another card's panel either (a menu over the folder).
        let others: Vec<Rectangle> = panels.iter().enumerate().filter(|(j, _)| *j != k).map(|(_, p)| *p).collect();
        let p = card.panel;
        let r = card.radius.clamp(0.0, p.width.min(p.height) / 2.0);
        let rows = (r * scale).ceil() as usize;
        for (i, (square, _)) in card.corners().into_iter().enumerate() {
            let (left, top) = (i == 0 || i == 3, i < 2);
            let mut last: Option<Rectangle> = None;
            let put = |piece: Option<Rectangle>, pieces: &mut Vec<Rectangle>| {
                if let Some(piece) = piece.and_then(|piece| piece.intersection(&viewport)) {
                    pieces.extend(cut(piece, &others));
                }
            };
            for j in 0..rows {
                // Physical row `j` from the panel's top (or bottom), and how
                // far in the panel's edge is where it is widest in it.
                let (from, to) = (j as f32 * px, ((j + 1) as f32 * px).min(r));
                let inset = card.inset(to);
                let y = if top { square.y + from } else { square.y + square.height - to };
                let x = if left {
                    let end = ((square.x + inset) * scale + 1e-3).floor() / scale;
                    (end > square.x).then_some((square.x, end - square.x))
                } else {
                    let start = ((square.x + square.width - inset) * scale - 1e-3).ceil() / scale;
                    let end = square.x + square.width;
                    (start < end).then_some((start, end - start))
                };
                let piece = x.map(|(x, w)| Rectangle::new(Point::new(x, y), Size::new(w, to - from)));
                // Rows as wide as the one before go with it.
                let merged = match (last.as_mut(), piece) {
                    (Some(prev), Some(piece)) if prev.x == piece.x && prev.width == piece.width => {
                        if !top {
                            prev.y = piece.y;
                        }
                        prev.height += piece.height;
                        true
                    }
                    _ => false,
                };
                if !merged {
                    put(last.take(), &mut pieces);
                    last = piece;
                }
            }
            put(last, &mut pieces);
        }
    }
    pieces
}

/// `rect` but for `holes`: rectangles next to each other, none over a hole.
pub fn cut(rect: Rectangle, holes: &[Rectangle]) -> Vec<Rectangle> {
    let mut pieces = vec![rect];
    for hole in holes {
        let mut left = Vec::with_capacity(pieces.len() + 3);
        for piece in pieces {
            let Some(over) = piece.intersection(hole).filter(|o| o.width > 0.0 && o.height > 0.0) else {
                left.push(piece);
                continue;
            };
            let (top, bottom) = (over.y - piece.y, piece.y + piece.height - (over.y + over.height));
            let (before, after) = (over.x - piece.x, piece.x + piece.width - (over.x + over.width));
            if top > 0.0 {
                left.push(Rectangle { height: top, ..piece });
            }
            if bottom > 0.0 {
                left.push(Rectangle { y: over.y + over.height, height: bottom, ..piece });
            }
            if before > 0.0 {
                left.push(Rectangle { x: piece.x, y: over.y, width: before, height: over.height });
            }
            if after > 0.0 {
                left.push(Rectangle { x: over.x + over.width, y: over.y, width: after, height: over.height });
            }
        }
        pieces = left;
    }
    pieces
}

/// `content`, not drawn over the panels of `cards`, their corners rounded as
/// they are ([`around`]): what is under a card of the popups' material does
/// not show through it, and what is beside its rounded corner still shows.
/// With no card it is `content` itself, at no cost.
pub struct Uncovered<'a> {
    content: Element<'a, Message>,
    cards: Vec<PartCard>,
    out_of_reach: bool,
}

impl<'a> Uncovered<'a> {
    pub fn new(content: impl Into<Element<'a, Message>>, cards: Vec<PartCard>) -> Self {
        Self { content: content.into(), cards, out_of_reach: false }
    }

    /// With something over it, the keyboard does not get to it: no key pressed
    /// does, nothing in it takes the focus from Tab, and what had it lets go.
    pub fn out_of_reach(mut self, out_of_reach: bool) -> Self {
        self.out_of_reach = out_of_reach;
        self
    }
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for Uncovered<'_> {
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

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        if self.out_of_reach {
            let mut unfocus = operation::focusable::unfocus();
            self.content.as_widget_mut().operate(tree, layout, renderer, &mut unfocus);
            return;
        }
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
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
        // What still has the focus from before the card came is not typed at.
        if self.out_of_reach && matches!(event, Event::Keyboard(keyboard::Event::KeyPressed { .. })) {
            return;
        }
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
        if self.cards.is_empty() {
            self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            return;
        }
        for piece in around(*viewport, &self.cards, style.scale_factor as f32) {
            renderer.with_layer(piece, |renderer| {
                self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, &piece);
            });
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }
}

impl<'a> From<Uncovered<'a>> for Element<'a, Message> {
    fn from(uncovered: Uncovered<'a>) -> Self {
        Element::new(uncovered)
    }
}

// ---------------------------------------------------------------------------
// The strip of pages
// ---------------------------------------------------------------------------

pub struct Page<'a> {
    pub index: usize,
    pub content: Element<'a, Message>,
    /// Where a dragged icon would land, in the page.
    pub mark: Option<(Rectangle, Color)>,
}

/// The pages side by side, in one layer. The strip runs the slide itself: it
/// reads where the pager is and places the pages there, with no new view and
/// no new layout per frame. The app hears from it when the page changes and
/// when one it was not given comes into sight.
///
/// A page keeps its widgets' state for as long as it is in the view, whether
/// it moves or not and whatever comes next to it: its labels are not shaped
/// again and its hovers do not blink when a slide starts or ends.
pub struct PageStrip<'a> {
    pages: Vec<Page<'a>>,
    pager: Pager,
    page_count: usize,
    stride: f32,
    /// The grid's distance from the left edge of its page.
    pad: f32,
    animate: bool,
    scrolls: bool,
    ahead: bool,
}

impl<'a> PageStrip<'a> {
    /// `pages` are the pager's `near_pages`, and those got ready ahead.
    pub fn new(pages: Vec<Page<'a>>, pager: Pager, page_count: usize, stride: f32, pad: f32) -> Self {
        Self { pages, pager, page_count, stride, pad, animate: true, scrolls: true, ahead: false }
    }

    pub fn animate(mut self, animate: bool) -> Self {
        self.animate = animate;
        self
    }

    /// Whether the wheel and the touchpad turn the pages.
    pub fn scrolls(mut self, scrolls: bool) -> Self {
        self.scrolls = scrolls;
        self
    }

    /// Whether, at rest, the pages a turn away are got ready: the app is asked
    /// for them, and their pictures are sent to the GPU before they show. The
    /// first frame of a slide has then nothing left to do but to slide.
    pub fn ahead(mut self, ahead: bool) -> Self {
        self.ahead = ahead;
        self
    }

    /// The slide is over, and the time is there to get the next one ready.
    fn is_idle(&self) -> bool {
        self.ahead && self.pager.next_tick(self.stride).is_none()
    }

    /// From the origin to the grid of a page, for a strip laid out at `strip`.
    fn places(&self, strip: Layout<'_>) -> impl Fn(usize) -> Vector + use<'a> {
        let (pager, stride) = (self.pager.clone(), self.stride);
        let origin = strip.position() - Point::ORIGIN + Vector::new(self.pad, 0.0);
        move |index| origin + Vector::new(pager.page_x(index, stride), 0.0)
    }

    /// Moves the pager with `turn` and tells the app what it has to know.
    fn turn(&self, shell: &mut Shell<'_, Message>, turn: impl FnOnce(&Pager)) {
        let before = self.pager.page();
        turn(&self.pager);
        let held = |index: &usize| self.pages.iter().any(|p| p.index == *index);
        if self.pager.page() != before
            || !self.pager.visible_pages(self.page_count, self.stride).iter().all(held)
        {
            shell.publish(Message::PagesTurned);
        }
        if let Some(at) = self.pager.next_tick(self.stride) {
            shell.request_redraw_at(at);
        }
    }
}

/// What the strip keeps between views: the pages the children of the tree
/// belong to, and their layouts. They are not part of the strip's own layout,
/// as they move without one.
struct Strip {
    shown: Vec<usize>,
    nodes: Vec<layout::Node>,
    /// The pages that have been drawn, in sight or not: what they show is on
    /// the GPU.
    drawn: RefCell<Vec<usize>>,
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for PageStrip<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Strip>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Strip {
            shown: self.pages.iter().map(|p| p.index).collect(),
            nodes: Vec::new(),
            drawn: RefCell::default(),
        })
    }

    fn children(&self) -> Vec<Tree> {
        self.pages.iter().map(|p| Tree::new(&p.content)).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        let strip = tree.state.downcast_mut::<Strip>();
        let before = std::mem::replace(&mut strip.shown, self.pages.iter().map(|p| p.index).collect());
        strip.drawn.get_mut().retain(|index| strip.shown.contains(index));
        let mut old: Vec<(usize, Tree)> = before.into_iter().zip(tree.children.drain(..)).collect();
        for page in &mut self.pages {
            let mut child = match old.iter().position(|(index, _)| *index == page.index) {
                Some(at) => old.swap_remove(at).1,
                None => Tree::new(&page.content),
            };
            child.diff(&mut page.content);
            tree.children.push(child);
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let size = limits.max();
        let loose = layout::Limits::new(Size::ZERO, size);
        let nodes = self
            .pages
            .iter_mut()
            .zip(&mut tree.children)
            .map(|(page, tree)| page.content.as_widget_mut().layout(tree, renderer, &loose))
            .collect();
        tree.state.downcast_mut::<Strip>().nodes = nodes;
        layout::Node::new(size)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        let place = self.places(layout);
        let nodes = &tree.state.downcast_ref::<Strip>().nodes;
        for ((page, tree), node) in self.pages.iter_mut().zip(&mut tree.children).zip(nodes) {
            // One got ready ahead is not there for the keyboard yet.
            if page.index != self.pager.page() && self.pager.page_x(page.index, self.stride).abs() >= self.stride {
                continue;
            }
            let by = place(page.index);
            page.content
                .as_widget_mut()
                .operate(tree, Layout::with_offset(by, node), renderer, operation);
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
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            self.turn(shell, |pager| pager.tick(self.page_count, self.stride, self.animate, *now));
            let held = |index: &usize| self.pages.iter().any(|p| p.index == *index);
            if self.is_idle() && !self.pager.beside(self.page_count).iter().all(held) {
                shell.publish(Message::PagesRested);
            }
        }
        // Tiles running past a still pointer would light up one after another.
        let passing = matches!(
            event,
            Event::Window(window::Event::RedrawRequested(_)) | Event::Mouse(mouse::Event::CursorMoved { .. })
        ) && self.pager.is_passing(self.stride);
        let felt = if passing { mouse::Cursor::Unavailable } else { cursor };
        let place = self.places(layout);
        let nodes = &tree.state.downcast_ref::<Strip>().nodes;
        for ((page, tree), node) in self.pages.iter_mut().zip(&mut tree.children).zip(nodes) {
            let layout = Layout::with_offset(place(page.index), node);
            page.content
                .as_widget_mut()
                .update(tree, event, layout, felt, renderer, clipboard, shell, viewport);
        }
        if let Event::Mouse(mouse::Event::WheelScrolled { delta }) = event
            && self.scrolls
            && !shell.is_event_captured()
            && cursor.is_over(layout.bounds())
        {
            self.turn(shell, |pager| {
                pager.on_scroll(*delta, self.page_count, self.stride, self.animate, Instant::now());
            });
            // It moved under the finger: seen at once, whatever comes next.
            shell.request_redraw();
            shell.capture_event();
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
        let place = self.places(layout);
        let nodes = &tree.state.downcast_ref::<Strip>().nodes;
        self.pages
            .iter()
            .zip(&tree.children)
            .zip(nodes)
            .map(|((page, tree), node)| {
                let by = place(page.index);
                let layout = Layout::with_offset(by, node);
                page.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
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
        let place = self.places(layout);
        let Strip { nodes, drawn, .. } = tree.state.downcast_ref::<Strip>();
        let idle = self.is_idle();
        for ((page, tree), node) in self.pages.iter().zip(&tree.children).zip(nodes) {
            let x = self.pager.page_x(page.index, self.stride);
            let is_new = !drawn.borrow().contains(&page.index);
            // Out of sight, a page is drawn once: nothing of it shows, and what
            // it needs is there when it comes.
            if x.abs() >= self.stride && !(idle && is_new) {
                continue;
            }
            if is_new {
                drawn.borrow_mut().push(page.index);
            }
            let layout = Layout::with_offset(place(page.index), node);
            page.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            if let Some((mark, color)) = page.mark {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: mark + (layout.position() - Point::ORIGIN),
                        border: Border { radius: (mark.width / 2.0).into(), ..Default::default() },
                        ..Default::default()
                    },
                    Background::Color(color),
                );
            }
        }
    }
}

impl<'a> From<PageStrip<'a>> for Element<'a, Message> {
    fn from(strip: PageStrip<'a>) -> Self {
        Element::new(strip)
    }
}

// ---------------------------------------------------------------------------
// The open folder's stage
// ---------------------------------------------------------------------------

/// A surface as it is closed (the tile's icon) or open (the card).
#[derive(Debug, Clone, Copy)]
pub struct Plate {
    pub fill: Color,
    pub edge: Color,
    pub shadow: Shadow,
}

#[derive(Debug, Clone, Copy)]
pub struct StagePaint {
    pub veil: Color,
    pub tile: Plate,
    pub card: Plate,
    pub card_radius: f32,
    /// The open card is of the popups' material: its frame (line and rim)
    /// and its second contact shadow, as the bar's cards of it.
    pub glass: Option<(FrameColors, Shadow)>,
}

/// An open folder: the veil over the grid and the card, which grows out of
/// the folder's tile and goes back into it. The card is one quad whose bounds
/// travel (nothing inside is scaled with it); what it holds reads the same
/// frame and places itself. Leaving, it is only a picture: every click goes
/// to the grid under it.
pub struct FolderStage<'a> {
    content: Element<'a, Message>,
    motion: Rc<FolderMotion>,
    card: Rectangle,
    paint: StagePaint,
    /// Where its veil is not: the panels of the cards of the popups' material.
    holes: Vec<PartCard>,
}

impl<'a> FolderStage<'a> {
    /// `content` is laid out in `card`, the open card's place on the screen.
    pub fn new(
        content: impl Into<Element<'a, Message>>,
        motion: Rc<FolderMotion>,
        card: Rectangle,
        paint: StagePaint,
    ) -> Self {
        Self { content: content.into(), motion, card, paint, holes: Vec::new() }
    }

    /// Its veil not drawn over `holes`: the cards of the popups' material,
    /// their corners rounded as they are ([`fill_around`]).
    pub fn holes(mut self, holes: Vec<PartCard>) -> Self {
        self.holes = holes;
        self
    }
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for FolderStage<'_> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let inside = layout::Limits::new(Size::ZERO, self.card.size());
        let content = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &inside);
        layout::Node::with_children(limits.max(), vec![content.move_to(self.card.position())])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        if !self.motion.is_leaving()
            && let Some(inside) = layout.children().next()
        {
            self.content.as_widget_mut().operate(&mut tree.children[0], inside, renderer, operation);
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
        let redraw = matches!(event, Event::Window(window::Event::RedrawRequested(_)));
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            if self.motion.tick(*now) {
                shell.request_redraw();
            }
            if self.motion.is_gone() {
                shell.publish(Message::FolderGone);
            }
            // Where it stays: its card may be of the popups' material now.
            if self.motion.take_rested() {
                shell.publish(Message::FolderRested);
            }
        }
        let leaving = self.motion.is_leaving();
        if leaving && !redraw {
            return;
        }
        let Some(inside) = layout.children().next() else {
            return;
        };
        let over_card = cursor.is_over(inside.bounds());
        let pressed = matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(_)) | Event::Touch(touch::Event::FingerPressed { .. })
        );
        if pressed && over_card && !self.motion.is_settled_enough() {
            shell.capture_event();
            return;
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            inside,
            if leaving { mouse::Cursor::Unavailable } else { cursor },
            renderer,
            clipboard,
            shell,
            viewport,
        );
        if leaving || shell.is_event_captured() || !cursor.is_over(layout.bounds()) {
            return;
        }
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(button)) => {
                if *button == mouse::Button::Left && !over_card {
                    shell.publish(Message::CloseFolder);
                }
                shell.capture_event();
            }
            Event::Touch(touch::Event::FingerPressed { .. }) => {
                if !over_card {
                    shell.publish(Message::CloseFolder);
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                if over_card {
                    shell.publish(Message::FolderScroll(*delta));
                }
                shell.capture_event();
            }
            _ => {}
        }
    }

    /// Never `None` while open: the grid under it does not see the pointer.
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        if self.motion.is_leaving() {
            return mouse::Interaction::None;
        }
        let inside = layout.children().next().map_or(mouse::Interaction::None, |inside| {
            self.content
                .as_widget()
                .mouse_interaction(&tree.children[0], inside, cursor, viewport, renderer)
        });
        if inside == mouse::Interaction::None { mouse::Interaction::Idle } else { inside }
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
        let Some(inside) = layout.children().next() else {
            return;
        };
        let (frame, opacity) = self.motion.compose(inside.bounds());
        let t = frame.progress;
        let now = frame.now();
        let StagePaint { veil, tile, card, card_radius, glass } = self.paint;
        fill_around(renderer, layout.bounds(), veil.scale_alpha(t), &self.holes);
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        let cursor = if self.motion.is_leaving() { mouse::Cursor::Unavailable } else { cursor };
        faded(renderer, opacity, |renderer| {
            let quad = renderer::Quad {
                bounds: now,
                border: Border {
                    radius: lerp(frame.origin.width * ICON_RADIUS, card_radius).into(),
                    width: 1.0,
                    color: mix(tile.edge, card.edge, t),
                },
                shadow: Shadow {
                    color: mix(tile.shadow.color, card.shadow.color, t),
                    offset: Vector::new(0.0, lerp(tile.shadow.offset.y, card.shadow.offset.y)),
                    blur_radius: lerp(tile.shadow.blur_radius, card.shadow.blur_radius),
                },
                ..Default::default()
            };
            let fill = mix(tile.fill, card.fill, t);
            // Of the popups' material: the card's frame and contact shadows,
            // as kit::card_frame draws them, and nothing else of card alpha
            // outside it.
            let framing = glass.map(|(colors, contact)| {
                let radius = lerp(frame.origin.width * ICON_RADIUS, card_radius);
                let g = lume_ui::frame::FrameGeometry::new(now, radius, style.scale_factor as f32, false);
                (g.framed_in(colors), colors, contact)
            });
            match &framing {
                Some((g, _, contact)) => {
                    lume_ui::frame::draw_panel(renderer, g, Color::TRANSPARENT, *contact);
                    lume_ui::frame::draw_panel(renderer, g, fill, quad.shadow);
                }
                None => renderer.with_motion(t < 1.0, |renderer| {
                    renderer.fill_quad(quad, Background::Color(fill));
                }),
            }
            self.content
                .as_widget()
                .draw(&tree.children[0], renderer, theme, style, inside, cursor, viewport);
            if let Some((g, colors, _)) = &framing {
                lume_ui::frame::draw_lines(renderer, g, *colors);
            }
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, cosmic::Theme, cosmic::Renderer>> {
        if self.motion.is_leaving() {
            return None;
        }
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout.children().next()?,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a> From<FolderStage<'a>> for Element<'a, Message> {
    fn from(stage: FolderStage<'a>) -> Self {
        Element::new(stage)
    }
}

/// The card's title and page dots: they keep their size, move with the card
/// and fade in once it has room for them.
pub struct StagePiece<'a> {
    content: Element<'a, Message>,
    motion: Rc<FolderMotion>,
}

impl<'a> StagePiece<'a> {
    pub fn new(content: impl Into<Element<'a, Message>>, motion: Rc<FolderMotion>) -> Self {
        Self { content: content.into(), motion }
    }
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for StagePiece<'_> {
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

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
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
        self.content
            .as_widget_mut()
            .update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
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
        let frame = self.motion.frame();
        let (now, card) = (frame.now(), frame.card);
        let at = layout.bounds().center();
        let by = if frame.progress < 1.0 {
            Vector::new(
                now.x + (at.x - card.x) * now.width / card.width.max(1.0) - at.x,
                now.y + (at.y - card.y) * now.height / card.height.max(1.0) - at.y,
            )
        } else {
            Vector::ZERO
        };
        faded(renderer, frame.text(), |renderer| {
            moved(renderer, by, viewport, |renderer, viewport| {
                self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            });
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }
}

impl<'a> From<StagePiece<'a>> for Element<'a, Message> {
    fn from(piece: StagePiece<'a>) -> Self {
        Element::new(piece)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How far `p` is inside the card `card` with corners of `r` (negative
    /// outside).
    fn depth_in(card: Rectangle, r: f32, p: Point) -> f32 {
        let (hx, hy) = (card.width / 2.0 - r, card.height / 2.0 - r);
        let (qx, qy) = ((p.x - card.center_x()).abs() - hx, (p.y - card.center_y()).abs() - hy);
        let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
        r - (out + qx.max(qy).min(0.0))
    }

    fn holding(rects: &[Rectangle], p: Point) -> usize {
        rects.iter().filter(|r| r.x <= p.x && p.x < r.x + r.width && r.y <= p.y && p.y < r.y + r.height).count()
    }

    /// Whether the physical pixel `(px, py)` at `scale` holds any of the panel
    /// of `card` (its rounded corners as drawn), and whether it is all panel.
    fn touched(card: &PartCard, scale: f32, px: i32, py: i32) -> (bool, bool) {
        let (mut any, mut all) = (false, true);
        for i in 0..8 {
            for j in 0..8 {
                let p = Point::new(
                    (px as f32 + (i as f32 + 0.5) / 8.0) / scale,
                    (py as f32 + (j as f32 + 0.5) / 8.0) / scale,
                );
                let inside = depth_in(card.panel, card.radius, p) > 0.0;
                any |= inside;
                all &= inside;
            }
        }
        (any, all)
    }

    /// How far, in physical pixels at `scale`, the middle of `(px, py)` is
    /// out of the panel of `card`.
    fn out_of(card: &PartCard, scale: f32, px: i32, py: i32) -> f32 {
        let p = Point::new((px as f32 + 0.5) / scale, (py as f32 + 0.5) / scale);
        -depth_in(card.panel, card.radius, p) * scale
    }

    /// Where lume-comp draws `rects`, in physical pixels at `scale`.
    fn drawn(rects: &[Rectangle], scale: f32) -> Vec<(i32, i32, i32, i32)> {
        rects
            .iter()
            .map(|r| {
                let at = |v: f32| on_pixel(v, scale) as i32;
                (at(r.x), at(r.y), at(r.x + r.width), at(r.y + r.height))
            })
            .collect()
    }

    const MENU_TEST_RADIUS: f32 = 14.0;

    fn test_cards() -> [(Rectangle, f32); 3] {
        [
            (Rectangle::new(Point::new(950.0, 460.0), Size::new(660.0, 520.0)), 30.0),
            (Rectangle::new(Point::new(630.3, 280.7), Size::new(661.0, 519.0)), 30.0),
            (Rectangle::new(Point::new(100.4, 80.6), Size::new(216.0, 181.3)), MENU_TEST_RADIUS),
        ]
    }

    /// A card of the popups' material is put where its panel's edges are
    /// whole pixels, logical and physical, a step away at most.
    #[test]
    fn a_cards_panel_is_on_whole_pixels() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            for (card, radius) in test_cards() {
                let snapped = snap_card(card, scale);
                let step = grid_step(scale);
                for (a, b) in [
                    (snapped.x, card.x),
                    (snapped.y, card.y),
                    (snapped.x + snapped.width, card.x + card.width),
                    (snapped.y + snapped.height, card.y + card.height),
                ] {
                    assert!((a - b).abs() <= step / 2.0 + 0.01, "{card:?} at {scale}: moved {a} from {b}");
                }
                let panel = PartCard::of(snapped, radius, scale).panel;
                for v in [panel.x, panel.y, panel.x + panel.width, panel.y + panel.height] {
                    assert!((v - v.round()).abs() < 1e-3, "{v} at {scale}");
                    assert!((v * scale - (v * scale).round()).abs() < 1e-3, "{v} at {scale}");
                }
            }
        }
    }

    /// The part lume-comp gives the popups' glass is the card's panel to the
    /// physical pixel: every pixel the panel touches is in it, its straight
    /// edges are the panel's, and only along a rounded corner does it hold a
    /// pixel or so beside the panel, which lume-comp leaves to the Launchpad's
    /// own glass. Whole logical pixels, none twice. The menu's corners were
    /// steps of the Launchpad's glass inside the card (R-F70 VM).
    #[test]
    fn a_cards_part_is_its_panel_to_the_pixel() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            for (card, radius) in test_cards() {
                let card = PartCard::of(snap_card(card, scale), radius, scale);
                let region = material_region(&[card], scale);
                assert!(region.len() < 70, "{}", region.len());
                for r in &region {
                    for v in [r.x, r.y, r.width, r.height] {
                        assert_eq!(v.fract(), 0.0, "{r:?}");
                    }
                }
                let rects = drawn(&region, scale);
                let p = card.panel;
                let (x0, y0) = ((p.x * scale).round() as i32, (p.y * scale).round() as i32);
                let (x1, y1) = (((p.x + p.width) * scale).round() as i32, ((p.y + p.height) * scale).round() as i32);
                let corner = (card.radius * scale).ceil() as i32 + 1;
                let at = format!("{card:?} at {scale}");
                for py in y0 - 3..y1 + 3 {
                    for px in x0 - 3..x1 + 3 {
                        let n = rects.iter().filter(|(a, b, c, d)| *a <= px && px < *c && *b <= py && py < *d).count();
                        assert!(n <= 1, "{px},{py} twice {at}");
                        let (any, _) = touched(&card, scale, px, py);
                        if any {
                            assert_eq!(n, 1, "{px},{py} of the panel without its glass {at}");
                        } else if n == 1 {
                            let in_corner =
                                (px < x0 + corner || px >= x1 - corner) && (py < y0 + corner || py >= y1 - corner);
                            assert!(in_corner, "{px},{py} beside a straight edge {at}");
                            let out = out_of(&card, scale, px, py);
                            assert!(out < scale + 1.5, "{px},{py} {out} px out of the panel {at}");
                        }
                    }
                }
            }
        }
    }

    /// Around the cards the grid is drawn up to the panels' rounded corners,
    /// never on a pixel a panel touches, in pieces next to each other.
    #[test]
    fn the_grid_keeps_to_the_panels_corners() {
        // Apart, and a menu over the folder's edge.
        let folder = test_cards()[1];
        let menu = test_cards()[2];
        let over = (Rectangle { x: 1200.3, y: 500.2, ..menu.0 }, menu.1);
        for (scale, set) in [1.0, 1.5, 1.75, 2.0].into_iter().flat_map(|scale| [(scale, [folder, menu]), (scale, [folder, over])]) {
            let cards: Vec<PartCard> =
                set.into_iter().map(|(card, radius)| PartCard::of(snap_card(card, scale), radius, scale)).collect();
            let viewport = Rectangle::with_size(Size::new(1600.0, 1000.0));
            let pieces = around(viewport, &cards, scale);
            assert!(pieces.len() < 4 * 4 + 2 * 4 * 50, "{}", pieces.len());
            let at = format!("at {scale}");
            for card in &cards {
                let p = card.panel;
                let (x0, y0) = ((p.x * scale).floor() as i32 - 3, (p.y * scale).floor() as i32 - 3);
                let (x1, y1) = (((p.x + p.width) * scale).ceil() as i32 + 3, ((p.y + p.height) * scale).ceil() as i32 + 3);
                for py in y0..y1 {
                    for px in x0..x1 {
                        let c = Point::new((px as f32 + 0.5) / scale, (py as f32 + 0.5) / scale);
                        let n = holding(&pieces, c);
                        assert!(n <= 1, "{px},{py} twice {at}");
                        let (any, _) = touched(card, scale, px, py);
                        if any {
                            assert_eq!(n, 0, "the grid on the panel at {px},{py} {at}");
                        } else if out_of(card, scale, px, py) > 1.5
                            && cards.iter().all(|other| !touched(other, scale, px, py).0)
                        {
                            assert_eq!(n, 1, "the grid cut away from {px},{py} {at}");
                        }
                    }
                }
            }
        }
    }

    /// Outside the panels' rectangles the veil is the very one it was; over
    /// them it is only in their corners, as a ring whose inside is the
    /// panel's arc.
    #[test]
    fn the_veil_is_the_same_but_over_the_panels() {
        let paint = VeilPaint {
            top: Color { a: 0.56, ..Color::from_rgb8(14, 17, 24) },
            middle: Color { a: 0.5, ..Color::from_rgb8(14, 17, 24) },
            bottom: Color { a: 0.56, ..Color::from_rgb8(14, 17, 24) },
        };
        let bounds = Rectangle::with_size(Size::new(1920.0, 1080.0));
        let cards = [
            PartCard::of(snap_card(Rectangle::new(Point::new(630.0, 280.0), Size::new(660.0, 520.0)), 1.5), 30.0, 1.5),
            PartCard::of(snap_card(Rectangle::new(Point::new(1500.4, 900.6), Size::new(216.0, 160.0)), 1.5), 14.0, 1.5),
        ];
        let holes: Vec<Rectangle> = cards.iter().map(|card| card.panel).collect();
        let veil = Veil::new(paint, false);
        let strips = veil.strips(bounds, 1.5);
        let pieces: Vec<(Rectangle, Color)> =
            strips.iter().flat_map(|(strip, color)| cut(*strip, &holes).into_iter().map(|r| (r, *color))).collect();
        for y in (0..1080).step_by(3) {
            for x in (0..1920).step_by(3) {
                let p = Point::new(x as f32 + 0.5, y as f32 + 0.5);
                let at = |list: &[(Rectangle, Color)]| -> Vec<Color> {
                    list.iter()
                        .filter(|(r, _)| r.x <= p.x && p.x < r.x + r.width && r.y <= p.y && p.y < r.y + r.height)
                        .map(|(_, c)| *c)
                        .collect()
                };
                if holding(&holes, p) > 0 {
                    assert!(at(&pieces).is_empty(), "veil over the panel at {p:?}");
                } else {
                    assert_eq!(at(&pieces), at(&strips), "the veil at {p:?}");
                }
            }
        }
        for card in cards {
            let p = card.panel;
            for (square, centre) in card.corners() {
                assert_eq!(square.width, card.radius);
                assert!(p.contains(square.center()), "{square:?} in {p:?}");
                // The arc's centre is a radius in from both sides the corner is on.
                let dx = (centre.x - p.x).min(p.x + p.width - centre.x);
                let dy = (centre.y - p.y).min(p.y + p.height - centre.y);
                assert!((dx - card.radius).abs() < 1e-3 && (dy - card.radius).abs() < 1e-3);
            }
        }
    }

    /// `over` blended on `ground`, which is premultiplied.
    fn blend(ground: Color, over: Color) -> Color {
        let rest = 1.0 - over.a;
        Color {
            r: over.r * over.a + ground.r * rest,
            g: over.g * over.a + ground.g * rest,
            b: over.b * over.a + ground.b * rest,
            a: over.a + ground.a * rest,
        }
    }

    #[test]
    fn the_veil_is_the_gradient_it_stands_for() {
        let dark = |a: f32| Color { a, ..Color::from_rgb8(14, 17, 24) };
        let light = |a: f32| Color { a, ..Color::from_rgb8(235, 239, 247) };
        let solid = |n: u8| Color::from_rgb8(n, n + 4, n + 9);
        let paints = [
            VeilPaint { top: dark(0.56), middle: dark(0.5), bottom: dark(0.56) },
            VeilPaint { top: light(0.68), middle: light(0.62), bottom: light(0.68) },
            VeilPaint { top: dark(1.0), middle: dark(0.97), bottom: dark(1.0) },
            VeilPaint { top: solid(16), middle: solid(21), bottom: solid(26) },
            VeilPaint { top: solid(20), middle: solid(20), bottom: solid(20) },
        ];
        for (size, scale) in [((2560.0, 1440.0), 1.5), ((1920.0, 1200.0), 1.0), ((1366.0, 768.0), 1.25)] {
            let bounds = Rectangle::with_size(Size::from(size));
            for paint in paints {
                for on_ground in [true, false] {
                    let strips = Veil::new(paint, on_ground).strips(bounds, scale);
                    assert!(strips.len() < 40, "{}", strips.len());
                    for row in 0..(bounds.height * scale) as u32 {
                        let y = (row as f32 + 0.5) / scale;
                        let mut here = strips.iter().filter(|(s, _)| s.y < y && y < s.y + s.height);
                        let ground = if on_ground { paint.ground() } else { Color::TRANSPARENT };
                        let seen = here.next().map_or(ground, |(_, color)| blend(ground, *color));
                        assert!(here.next().is_none(), "two strips at {y}");
                        // The gradient, at this row.
                        let part = (y / bounds.height * 2.0 - 1.0).abs();
                        let meant = paint.towards(if y < bounds.center_y() { paint.top } else { paint.bottom }, part);
                        let meant = blend(Color::TRANSPARENT, meant);
                        for (seen, meant) in [(seen.r, meant.r), (seen.g, meant.g), (seen.b, meant.b), (seen.a, meant.a)] {
                            assert!((seen - meant).abs() < 0.6 / 255.0, "{paint:?} at {y}: {seen} for {meant}");
                        }
                    }
                }
            }
        }
    }
}
