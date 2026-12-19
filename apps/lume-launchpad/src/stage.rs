// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Launchpad is drawn on: the layers it comes in and goes out with,
//! the strip its pages slide on, and the stage an open folder stands on.
//!
//! Like the tiles, these move only what is drawn and drive their own frames;
//! the app hears from them once, when something is gone for good.

use std::rc::Rc;
use std::time::Instant;

use cosmic::Element;
use cosmic::iced::core::widget::{Operation, Tree, tree};
use cosmic::iced::core::{
    Clipboard, Layout, Renderer as _, Shell, Widget, layout, overlay, renderer,
};
use cosmic::iced::{
    Background, Border, Color, Event, Length, Point, Rectangle, Shadow, Size, Vector, mouse, touch, window,
};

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
}

impl<'a> EntranceLayer<'a> {
    pub fn new(content: impl Into<Element<'a, Message>>, entrance: Rc<Entrance>, kind: LayerKind) -> Self {
        Self { content: content.into(), entrance, kind }
    }
}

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
}

impl<'a> PageStrip<'a> {
    /// `pages` are the pager's `near_pages`.
    pub fn new(pages: Vec<Page<'a>>, pager: Pager, page_count: usize, stride: f32, pad: f32) -> Self {
        Self { pages, pager, page_count, stride, pad, animate: true, scrolls: true }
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
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for PageStrip<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Strip>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Strip { shown: self.pages.iter().map(|p| p.index).collect(), nodes: Vec::new() })
    }

    fn children(&self) -> Vec<Tree> {
        self.pages.iter().map(|p| Tree::new(&p.content)).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        let strip = tree.state.downcast_mut::<Strip>();
        let before = std::mem::replace(&mut strip.shown, self.pages.iter().map(|p| p.index).collect());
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
        let nodes = &tree.state.downcast_ref::<Strip>().nodes;
        for ((page, tree), node) in self.pages.iter().zip(&tree.children).zip(nodes) {
            let x = self.pager.page_x(page.index, self.stride);
            if x.abs() >= self.stride {
                continue;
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
}

impl<'a> FolderStage<'a> {
    /// `content` is laid out in `card`, the open card's place on the screen.
    pub fn new(
        content: impl Into<Element<'a, Message>>,
        motion: Rc<FolderMotion>,
        card: Rectangle,
        paint: StagePaint,
    ) -> Self {
        Self { content: content.into(), motion, card, paint }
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
        let StagePaint { veil, tile, card, card_radius } = self.paint;
        renderer.fill_quad(
            renderer::Quad { bounds: layout.bounds(), ..Default::default() },
            Background::Color(veil.scale_alpha(t)),
        );
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        let cursor = if self.motion.is_leaving() { mouse::Cursor::Unavailable } else { cursor };
        faded(renderer, opacity, |renderer| {
            renderer.fill_quad(
                renderer::Quad {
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
                },
                Background::Color(mix(tile.fill, card.fill, t)),
            );
            self.content
                .as_widget()
                .draw(&tree.children[0], renderer, theme, style, inside, cursor, viewport);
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
