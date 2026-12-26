// SPDX-License-Identifier: GPL-3.0-or-later
//! The frame of the shell's cards: the bar's popovers and menus and the
//! launcher, with the edge a window has in the compositor (`shadow.frag`'s
//! line, `rim.rs`'s rim): an opaque line one physical pixel wide, and right
//! inside it an opaque rim one physical pixel wide, a little lighter than the
//! panel ([`FrameColors`]).
//!
//! Both are drawn inside the card's bounds, so its layout, its surface, where
//! it takes clicks and its outer radius are the ones it had with the old
//! hairline. The panel keeps the opacity Settings gives it (the compositor's
//! glass is behind it), and its shadow is the one it had.
//!
//! As the compositor draws a window's line over the window, the frame is
//! drawn over what the card holds, in a layer of its own: a row or a fade
//! that reaches the card's edge does not cover it. The panel stops where the
//! line starts, so the line alone makes the card's outer edge.
//!
//! The frame is put on the pixel grid by itself, in the window's pixels:
//! the line's edges on whole physical pixels, the rim and the panel exactly
//! one physical pixel in. So both are one physical pixel at any scale,
//! wherever the card is put, and while it is drawn larger or smaller than it
//! is laid out (the switcher's pop-in), where the shader no longer snaps a
//! quad and would round each edge on its own at rest. The shadow goes in a
//! quad of its own, off the grid: the shader would snap a quad by the corner
//! of its shadow.
//!
//! A sheet of `nevoa` has no rim ([`FrameColors::rimless`]): its panel goes to
//! the card's edge and the line is laid over it, so that at a corner, where
//! the edges of both are smoothed, there is no gap for one to leave. Its shadow
//! is on the grid with it, or there would be one between the two.
//!
//! On the popups' material the rim is the light of lume-comp's lens instead
//! ([`Framed::lens`], `crate::relief::draw_lens`), inside the line.

use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::image;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::operation::Operation;
use cosmic::iced::advanced::widget::tree::{self, Tree};
use cosmic::iced::advanced::widget::{Id, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, overlay};
use cosmic::iced::{
    Background, Border, Color, Event, Length, Rectangle, Shadow, Size, Transformation, Vector, mouse,
};

use crate::palette::FrameColors;
use crate::relief::{Edge, Lens};

/// The width of one physical pixel in logical pixels at `scale`.
pub fn physical_px(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 { 1.0 / scale } else { 1.0 }
}

/// Where the frame's quads go, in the window's logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameGeometry {
    /// What casts the shadow: the card where it is drawn, off the grid; with no
    /// rim, on it.
    pub card: Rectangle,
    /// The card on the pixel grid: the line.
    pub outer: Rectangle,
    pub outer_radius: f32,
    /// The line's width: see [`FrameGeometry::new`].
    pub line_width: f32,
    /// One physical pixel in from the line: the rim, and the panel.
    pub inner: Rectangle,
    pub inner_radius: f32,
    pub rim_width: f32,
}

/// `v` logical pixels at `scale` to the nearest physical pixel, as the quad
/// shader snaps an edge (`round(v + 0.001)`, a half to the even one).
pub fn on_grid(v: f32, scale: f32) -> f32 {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    (v * scale + 0.001).round_ties_even() / scale
}

impl FrameGeometry {
    /// The frame of a card drawn at `bounds` (in the window's logical
    /// pixels) with corners of `radius`, at `scale`.
    ///
    /// The line's edges are those of `bounds` on the grid, where the shader
    /// snaps them for a card at rest. The rim's corners are the line's, one
    /// physical pixel in (its radius one pixel less), so the two are one
    /// band with no gap at the corners. The line is one and a half pixels
    /// wide under the rim: on a straight edge the rim covers that half
    /// pixel, and at a corner, where the edges of both are smoothed over the
    /// same pixels, the line stays opaque under the rim's smoothing instead
    /// of letting the panel show between the two. `faded` (a group fade
    /// drawn by the app, where the rim no longer covers it) keeps the line
    /// to its own pixel, so nothing of it shows through the rim.
    pub fn new(bounds: Rectangle, radius: f32, scale: f32, faded: bool) -> Self {
        let px = physical_px(scale);
        let (x, y) = (on_grid(bounds.x, scale), on_grid(bounds.y, scale));
        let outer = Rectangle {
            x,
            y,
            width: (on_grid(bounds.x + bounds.width, scale) - x).max(0.0),
            height: (on_grid(bounds.y + bounds.height, scale) - y).max(0.0),
        };
        let half = (outer.width.min(outer.height) * 0.5).max(0.0);
        let outer_radius = radius.clamp(0.0, half);
        let inner = Rectangle {
            x: outer.x + px,
            y: outer.y + px,
            width: (outer.width - 2.0 * px).max(0.0),
            height: (outer.height - 2.0 * px).max(0.0),
        };
        let line = if faded { px } else { 1.5 * px };
        Self {
            card: bounds,
            outer,
            outer_radius,
            line_width: line.min(half),
            inner,
            inner_radius: (outer_radius - px).max(0.0),
            rim_width: px.min((inner.width.min(inner.height) * 0.5).max(0.0)),
        }
    }

    /// The same for a frame of `colors`: with no rim, the panel is the whole
    /// card and the line one physical pixel. The shadow is cut out by the
    /// panel's own edge: by the card's, off the grid, a sheet as tall as its
    /// words had a row of pixels under it that neither of the two reached.
    #[must_use]
    pub fn framed_in(self, colors: FrameColors) -> Self {
        if !colors.rimless() {
            return self;
        }
        let px = self.inner.x - self.outer.x;
        Self { card: self.outer, line_width: self.line_width.min(px), inner: self.outer, inner_radius: self.outer_radius, rim_width: 0.0, ..self }
    }
}

/// Draws `f` in the window's logical pixels, undoing `transformation` (the
/// one in force, see [`renderer::Renderer::transformation`]). Drawn at no
/// size (or none that is a number), there is nothing to undo nor to see:
/// `f` is not drawn.
pub fn in_window<R: renderer::Renderer>(renderer: &mut R, transformation: Transformation, f: impl FnOnce(&mut R)) {
    let zoom = transformation.scale_factor();
    if transformation == Transformation::IDENTITY {
        f(renderer);
    } else if zoom.is_finite() && zoom > 0.0 {
        renderer.with_transformation(transformation.inverse(), f);
    }
}

/// Draws a card's shadow and its panel (`background`, with the opacity it
/// has), under what the card holds, in the window's logical pixels.
pub fn draw_panel<R: renderer::Renderer>(renderer: &mut R, g: &FrameGeometry, background: Color, shadow: Shadow) {
    if shadow.color.a > 0.0 {
        // Not for the shader to snap, which would by the shadow's corner. It
        // is drawn only outside the quad, so nothing of it is seen in the card.
        renderer.fill_quad(
            renderer::Quad {
                bounds: g.card,
                border: Border { radius: g.outer_radius.into(), ..Border::default() },
                shadow,
                snap: false,
            },
            Background::Color(Color::TRANSPARENT),
        );
    }
    if g.inner.width > 0.0 && g.inner.height > 0.0 {
        renderer.fill_quad(
            renderer::Quad {
                bounds: g.inner,
                border: Border { radius: g.inner_radius.into(), ..Border::default() },
                shadow: Shadow::default(),
                snap: true,
            },
            Background::Color(background),
        );
    }
}

/// Draws a card's frame, over what it holds, in the window's logical pixels.
pub fn draw_lines<R: renderer::Renderer>(renderer: &mut R, g: &FrameGeometry, colors: FrameColors) {
    // Its own layer, after the card's: a layer is drawn over the ones before
    // it, whatever they hold. A pixel of room for the snapping.
    renderer.with_layer(g.outer.expand(1.0), |renderer| {
        renderer.fill_quad(
            renderer::Quad {
                bounds: g.outer,
                border: Border { radius: g.outer_radius.into(), width: g.line_width, color: colors.outer },
                shadow: Shadow::default(),
                snap: true,
            },
            Background::Color(Color::TRANSPARENT),
        );
        if !colors.rimless() && g.inner.width > 0.0 && g.inner.height > 0.0 {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: g.inner,
                    border: Border { radius: g.inner_radius.into(), width: g.rim_width, color: colors.inner },
                    shadow: Shadow::default(),
                    snap: true,
                },
                Background::Color(Color::TRANSPARENT),
            );
        }
    });
}

/// Draws a card's line and, inside it instead of the rim, the light of a
/// raised lens at `tone` drawn as `edge` (the popups' material), over what
/// the card holds, in the window's logical pixels.
pub fn draw_line_and_lens<R>(renderer: &mut R, g: &FrameGeometry, line: Color, tone: f32, edge: Edge, scale: f32)
where
    R: renderer::Renderer + image::Renderer<Handle = image::Handle>,
{
    renderer.with_layer(g.outer.expand(1.0), |renderer| {
        renderer.fill_quad(
            renderer::Quad {
                bounds: g.outer,
                border: Border { radius: g.outer_radius.into(), width: g.line_width, color: line },
                shadow: Shadow::default(),
                snap: true,
            },
            Background::Color(Color::TRANSPARENT),
        );
        crate::relief::draw_lens(renderer, g.inner, g.inner_radius, Lens::raised(tone).with_edge(edge), scale);
    });
}

/// A card: `content` (a container that lays it out and clips it) over its
/// panel and in its frame. Everything but the drawing is the content's.
pub struct Framed<'a, Message, Theme = cosmic::Theme, R = cosmic::Renderer> {
    content: cosmic::iced::Element<'a, Message, Theme, R>,
    background: Color,
    radius: f32,
    colors: FrameColors,
    shadow: Shadow,
    /// A second shadow under the first (the popups' material casts two short ones).
    also: Option<Shadow>,
    /// The lens's light at this tone instead of the rim (the popups' material).
    lens: Option<f32>,
    /// How that light is drawn: the widget's lens unless opted out.
    edge: Edge,
}

/// `content` drawn as a card: a panel of `background` with corners of
/// `radius`, framed in `colors`, casting `shadow`.
pub fn framed<'a, Message>(
    content: impl Into<cosmic::Element<'a, Message>>,
    background: Color,
    radius: f32,
    colors: FrameColors,
    shadow: Shadow,
) -> Framed<'a, Message> {
    Framed::new(content, background, radius, colors, shadow)
}

impl<'a, Message, Theme, R> Framed<'a, Message, Theme, R> {
    /// [`framed`], for any theme and renderer.
    pub fn new(
        content: impl Into<cosmic::iced::Element<'a, Message, Theme, R>>,
        background: Color,
        radius: f32,
        colors: FrameColors,
        shadow: Shadow,
    ) -> Self {
        Self { content: content.into(), background, radius, colors, shadow, also: None, lens: None, edge: Edge::Widget }
    }

    /// A second shadow, drawn with the first: the popups' material's contact
    /// shadow is two short ones (`PopupGlass::contact`).
    #[must_use]
    pub fn and_shadow(mut self, shadow: Shadow) -> Self {
        self.also = Some(shadow);
        self
    }

    /// The light of lume-comp's lens on a widget, at `tone` (0 light, 1
    /// dark), inside the line instead of the rim: a card of the popups'
    /// material (approved 21/12, `#bordas`). The line keeps to its pixel.
    /// None: the rim, as without the material.
    #[must_use]
    pub fn lens(mut self, tone: impl Into<Option<f32>>) -> Self {
        self.lens = tone.into();
        self
    }

    /// That light drawn as `edge` instead of the widget's lens: a topbar
    /// popup's card is [`Edge::Soft`] (`PopupGlass::card_edge`).
    #[must_use]
    pub fn edge(mut self, edge: Edge) -> Self {
        self.edge = edge;
        self
    }
}

impl<Message, Theme, R> Widget<Message, Theme, R> for Framed<'_, Message, Theme, R>
where
    R: renderer::Renderer + image::Renderer<Handle = image::Handle>,
{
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

    fn layout(&mut self, tree: &mut Tree, renderer: &R, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &R, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &R,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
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
        renderer: &R,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut R,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if !(bounds.width > 0.0 && bounds.height > 0.0 && bounds.intersects(viewport)) {
            self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            return;
        }
        // Drawn larger or smaller than laid out (the switcher's pop-in), or
        // moved: the frame is put on the grid where the card is drawn.
        let transformation = renderer.transformation();
        let zoom = transformation.scale_factor();
        let g = FrameGeometry::new(
            bounds * transformation,
            self.radius * zoom,
            style.scale_factor as f32,
            renderer.opacity() < 1.0 || self.lens.is_some(),
        );
        let g = if self.lens.is_none() { g.framed_in(self.colors) } else { g };
        let zoomed = |s: Shadow| Shadow { offset: s.offset * zoom, blur_radius: s.blur_radius * zoom, ..s };
        let shadow = zoomed(self.shadow);
        if let Some(also) = self.also.filter(|s| s.color.a > 0.0) {
            in_window(renderer, transformation, |renderer| draw_panel(renderer, &g, Color::TRANSPARENT, zoomed(also)));
        }
        in_window(renderer, transformation, |renderer| draw_panel(renderer, &g, self.background, shadow));
        self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
        in_window(renderer, transformation, |renderer| match self.lens {
            None => draw_lines(renderer, &g, self.colors),
            Some(tone) => draw_line_and_lens(renderer, &g, self.colors.outer, tone, self.edge, style.scale_factor as f32),
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &R,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, R>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &R,
        dnd_rectangles: &mut DndDestinationRectangles,
    ) {
        self.content.as_widget().drag_destinations(tree, layout, renderer, dnd_rectangles);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(
        &self,
        layout: Layout<'_>,
        state: &Tree,
        cursor: mouse::Cursor,
    ) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, state, cursor)
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(
        &self,
        layout: Layout<'_>,
        state: &Tree,
        out: &mut Vec<cosmic::iced_accessibility::Over>,
    ) {
        self.content.as_widget().a11y_covers(layout, state, out)
    }

    fn id(&self) -> Option<Id> {
        self.content.as_widget().id()
    }

    fn set_id(&mut self, id: Id) {
        self.content.as_widget_mut().set_id(id);
    }
}

impl<'a, Message: 'a, Theme: 'a, R> From<Framed<'a, Message, Theme, R>> for cosmic::iced::Element<'a, Message, Theme, R>
where
    R: renderer::Renderer + image::Renderer<Handle = image::Handle> + 'a,
{
    fn from(framed: Framed<'a, Message, Theme, R>) -> Self {
        cosmic::iced::Element::new(framed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{FRAME_LINE_DARK, FRAME_LINE_LIGHT, Palette, card_alpha, over};
    use renderer::Renderer as _;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Records the quads and layers as the wgpu renderer hands them to its
    /// layers: in the window's logical pixels (`Layer::draw_quad`), with the
    /// opacity in force, and not snapped while drawn larger or smaller than
    /// laid out (`moving`).
    #[derive(Debug, Clone, PartialEq)]
    enum Drawn {
        Quad(renderer::Quad, Background),
        Layer(Rectangle),
        LayerEnd,
        /// An image's bounds and opacity.
        Image(Rectangle, f32),
    }

    #[derive(Default)]
    struct Recorder {
        drawn: Vec<Drawn>,
        opacity: Vec<f32>,
        transformations: Vec<Transformation>,
    }

    impl Recorder {
        fn quads(&self) -> Vec<(renderer::Quad, Background)> {
            self.drawn.iter().filter_map(|d| if let Drawn::Quad(q, b) = d { Some((*q, *b)) } else { None }).collect()
        }
    }

    impl renderer::Renderer for Recorder {
        fn start_layer(&mut self, bounds: Rectangle) {
            let bounds = bounds * self.transformation();
            self.drawn.push(Drawn::Layer(bounds));
        }
        fn end_layer(&mut self) {
            self.drawn.push(Drawn::LayerEnd);
        }
        fn start_transformation(&mut self, transformation: Transformation) {
            let t = self.transformation() * transformation;
            self.transformations.push(t);
        }
        fn end_transformation(&mut self) {
            self.transformations.pop();
        }
        fn transformation(&self) -> Transformation {
            self.transformations.last().copied().unwrap_or(Transformation::IDENTITY)
        }
        fn start_opacity(&mut self, opacity: f32) {
            self.opacity.push(self.opacity() * opacity);
        }
        fn end_opacity(&mut self) {
            self.opacity.pop();
        }
        fn opacity(&self) -> f32 {
            self.opacity.last().copied().unwrap_or(1.0)
        }
        fn fill_quad(&mut self, quad: renderer::Quad, background: impl Into<Background>) {
            let t = self.transformation();
            let zoom = t.scale_factor();
            let quad = renderer::Quad {
                bounds: quad.bounds * t,
                border: Border { radius: quad.border.radius * zoom, width: quad.border.width * zoom, ..quad.border },
                shadow: Shadow {
                    offset: quad.shadow.offset * zoom,
                    blur_radius: quad.shadow.blur_radius * zoom,
                    ..quad.shadow
                },
                snap: quad.snap && (zoom - 1.0).abs() <= 1e-4,
            };
            self.drawn.push(Drawn::Quad(quad, background.into()));
        }
        fn reset(&mut self, _new_bounds: Rectangle) {
            self.drawn.clear();
        }
        fn allocate_image(
            &mut self,
            _handle: &cosmic::iced::advanced::image::Handle,
            _callback: impl FnOnce(
                Result<cosmic::iced::advanced::image::Allocation, cosmic::iced::advanced::image::Error>,
            ) + Send
            + 'static,
        ) {
        }
    }

    impl image::Renderer for Recorder {
        type Handle = image::Handle;
        fn load_image(&self, _handle: &image::Handle) -> Result<image::Allocation, image::Error> {
            Err(image::Error::Empty)
        }
        fn measure_image(&self, _handle: &image::Handle) -> Option<Size<u32>> {
            None
        }
        fn draw_image(&mut self, image: image::Image, bounds: Rectangle, _clip_bounds: Rectangle) {
            let bounds = bounds * self.transformation();
            self.drawn.push(Drawn::Image(bounds, image.opacity));
        }
    }

    const SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];

    /// The physical pixels the wgpu quad shader covers with `q` at `scale`:
    /// `[x0, y0, x1, y1]`, snapped as in `solid_vs_main` (WGSL's `round`
    /// takes a half to the even one).
    fn covered(q: &renderer::Quad, scale: f32) -> [f32; 4] {
        let edge = |v: f32| if q.snap { (v * scale + 0.001).round_ties_even() } else { v * scale };
        let r = q.bounds;
        [edge(r.x), edge(r.y), edge(r.x + r.width), edge(r.y + r.height)]
    }

    /// What a card holds: one quad over all of it.
    struct Filler;

    const FILL: Color = Color::from_rgb(1.0, 0.0, 0.0);

    impl Widget<(), (), Recorder> for Filler {
        fn size(&self) -> Size<Length> {
            Size::new(Length::Fill, Length::Fill)
        }
        fn layout(&mut self, _tree: &mut Tree, _renderer: &Recorder, limits: &layout::Limits) -> layout::Node {
            layout::Node::new(limits.max())
        }
        fn draw(
            &self,
            _tree: &Tree,
            renderer: &mut Recorder,
            _theme: &(),
            _style: &renderer::Style,
            layout: Layout<'_>,
            _cursor: mouse::Cursor,
            _viewport: &Rectangle,
        ) {
            renderer.fill_quad(renderer::Quad { bounds: layout.bounds(), ..renderer::Quad::default() }, FILL);
        }
    }

    const RADIUS: f32 = 22.0;

    /// Draws a card of `size` laid out at the origin with `Filler` in it,
    /// at `scale` and `opacity`, through `transformation`.
    fn draw_moved(
        size: Size,
        scale: f32,
        opacity: f32,
        transformation: Transformation,
        bg: Color,
        colors: FrameColors,
        shadow: Shadow,
    ) -> Recorder {
        let mut card: cosmic::iced::Element<'_, (), (), Recorder> =
            Framed::new(cosmic::iced::Element::new(Filler), bg, RADIUS, colors, shadow).into();
        let mut r = Recorder::default();
        let mut tree = Tree::new(&card);
        let node = card.as_widget_mut().layout(&mut tree, &r, &layout::Limits::new(Size::ZERO, size));
        let style = renderer::Style { scale_factor: scale as f64, ..renderer::Style::default() };
        let viewport = Rectangle::new([0.0, 0.0].into(), size);
        r.with_transformation(transformation, |r| {
            r.with_opacity(opacity, |r| {
                card.as_widget().draw(&tree, r, &(), &style, Layout::new(&node), mouse::Cursor::Unavailable, &viewport);
            });
        });
        r
    }

    fn draw_card(size: Size, scale: f32, opacity: f32, bg: Color, colors: FrameColors, shadow: Shadow) -> Recorder {
        draw_moved(size, scale, opacity, Transformation::IDENTITY, bg, colors, shadow)
    }

    /// The shadow begins where the sheet ends, however tall its words make it:
    /// between the two there was a row of pixels with neither.
    #[test]
    fn a_sheet_without_a_rim_casts_its_shadow_from_its_own_edge() {
        const PANEL: Color = Color::from_rgba(0.1, 0.1, 0.1, 0.86);
        let colors = FrameColors::line(Color::from_rgba(1.0, 1.0, 1.0, 0.13));
        let shadow = Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.4), offset: Vector::new(0.0, 1.0), blur_radius: 2.0 };
        for scale in [1.0, 16.0 / 15.0, 1.2, 1.25, 1.5, 1.6, 2.0] {
            for tenth in 0..10_u8 {
                // Its place and its width are off the grid too, each its own way.
                let part = f32::from(tenth) / 10.0;
                let size = Size::new(300.0 + part * 0.7, 200.0 + part);
                let at = Transformation::translate(40.0 + part * 0.9, 30.0 + part * 0.3);
                let r = draw_moved(size, scale, 1.0, at, PANEL, colors, shadow);
                let quads = r.quads();
                let what = format!("{scale}, {size:?}");
                let [cast] = quads.iter().filter(|(q, _)| q.shadow.color.a > 0.0).map(|(q, _)| q).collect::<Vec<_>>()[..] else { panic!("{what}") };
                let [panel] = quads.iter().filter(|(_, b)| *b == Background::Color(PANEL)).map(|(q, _)| q).collect::<Vec<_>>()[..] else { panic!("{what}") };
                assert_eq!((cast.bounds, cast.border.radius), (panel.bounds, panel.border.radius), "{what}");
                assert!(!cast.snap, "{what}");
                // On the grid already: the shader moves the panel no more.
                let Rectangle { x, y, width, height } = panel.bounds;
                for edge in [x, y, x + width, y + height].map(|v| v * scale) {
                    assert!((edge - edge.round()).abs() < 2e-3, "{what}: {edge}");
                }
            }
        }
    }

    /// The card's line and rim, as the shader puts them on the screen: the
    /// line on whole physical pixels around where the card is drawn
    /// (`card`, in the window), the rim and the panel exactly one physical
    /// pixel in, both one physical pixel wide, the line one and a half
    /// under the rim (one when `faded`).
    fn assert_one_and_one(r: &Recorder, scale: f32, card: Rectangle, radius: f32, faded: bool, bg: Color, colors: FrameColors, what: &str) {
        let quads = r.quads();
        let find = |pick: &dyn Fn(&renderer::Quad, &Background) -> bool| {
            let found: Vec<_> = quads.iter().filter(|(q, b)| pick(q, b)).collect();
            assert_eq!(found.len(), 1, "{what}: {quads:?}");
            found[0].0
        };
        let line = find(&|q, _| q.border.color == colors.outer && q.border.width > 0.0);
        let rim = find(&|q, _| q.border.color == colors.inner && q.border.width > 0.0);
        let panel = find(&|_, b| *b == Background::Color(bg));
        let (o, i, p) = (covered(&line, scale), covered(&rim, scale), covered(&panel, scale));
        let want = [card.x * scale, card.y * scale, (card.x + card.width) * scale, (card.y + card.height) * scale];
        for k in 0..4 {
            assert!((o[k] - o[k].round()).abs() < 2e-3, "{what}: line off the grid {o:?}");
            assert!((o[k] - want[k]).abs() <= 0.5 + 2e-3, "{what}: line {o:?} not where the card is {want:?}");
            let inward = if k < 2 { 1.0 } else { -1.0 };
            assert!((i[k] - o[k] - inward).abs() < 2e-3, "{what}: rim {i:?} not one pixel in from {o:?}");
            assert!((p[k] - i[k]).abs() < 2e-3, "{what}: panel {p:?} is not the rim's {i:?}");
        }
        assert!((rim.border.width * scale - 1.0).abs() < 1e-3, "{what}: rim {}", rim.border.width * scale);
        let want_line = if faded { 1.0 } else { 1.5 };
        assert!((line.border.width * scale - want_line).abs() < 1e-3, "{what}: line {}", line.border.width * scale);
        let (lr, rr) = (line.border.radius.top_left, rim.border.radius.top_left);
        assert!((lr - radius).abs() < 1e-3, "{what}: radius {lr} for {radius}");
        assert!(((lr - rr) * scale - 1.0).abs() < 1e-3, "{what}: rim radius {rr} for {lr}");
        // The lines' layer holds them.
        let layer = r.drawn.iter().find_map(|d| if let Drawn::Layer(l) = d { Some(*l) } else { None }).unwrap();
        assert!(layer.contains(line.bounds.position()) && layer.width > line.bounds.width, "{what}: layer {layer:?}");
    }

    #[test]
    fn the_frame_is_opaque_on_both_themes_at_any_transparency() {
        let accent = Color::from_rgb8(0x0A, 0x84, 0xFF);
        for dark in [false, true] {
            for blur in [false, true] {
                for opacity in [0.0_f32, 0.3, 0.5, 0.68, 0.72, 0.85, 0.94, 1.0] {
                    let p = Palette::new_with_blur(dark, accent, opacity, blur);
                    let what = format!("dark={dark} blur={blur} opacity={opacity}");
                    assert_eq!(p.card.frame.outer.a, 1.0, "{what}");
                    assert_eq!(p.card.frame.inner.a, 1.0, "{what}");
                    // The panel keeps the opacity Settings gives it.
                    assert!((p.card.bg.a - card_alpha(crate::tokens::now(), opacity, blur)).abs() < 1e-6, "{what}");
                    let solid = Color { a: 1.0, ..p.card.bg };
                    if dark {
                        assert_eq!(p.card.frame.outer, FRAME_LINE_DARK, "{what}");
                        assert_eq!(p.card.frame.inner, over(solid, Color::WHITE, 0.20), "{what}");
                        // The hairline everything else uses is the one it was.
                        assert_eq!(p.card.edge, over(p.card.bg, Color::WHITE, 0.095), "{what}");
                    } else {
                        assert_eq!(p.card.frame.outer, FRAME_LINE_LIGHT, "{what}");
                        assert_eq!(p.card.frame.inner, over(solid, Color::WHITE, 0.50), "{what}");
                        assert_eq!(p.card.edge, Color::from_rgba(1.0, 1.0, 1.0, if blur { 0.72 } else { 0.85 }), "{what}");
                    }
                }
            }
        }
        assert_eq!(FRAME_LINE_LIGHT, Color::from_rgb8(0xBA, 0xBA, 0xBA));
        assert_eq!(FRAME_LINE_DARK, Color::from_rgb8(0x0D, 0x0E, 0x11));
    }

    #[test]
    fn on_grid_rounds_as_the_shader_does() {
        for scale in SCALES {
            for k in -40..400 {
                let v = k as f32 / 8.0;
                let want = (v * scale + 0.001).round_ties_even();
                assert!((on_grid(v, scale) * scale - want).abs() < 1e-3, "v={v} scale={scale}");
                // On the grid it stays: the shader's own snap leaves it.
                let g = on_grid(v, scale);
                assert!(((g * scale + 0.001).round_ties_even() - g * scale).abs() < 1e-3, "v={v} scale={scale}");
            }
        }
    }

    /// Fractions of a pixel a card is moved by, at every logical step, with
    /// the ones where the shader's `round` meets a half (`v + 0.001` on
    /// `.5`), which the frame's own edges must not split between pixels.
    fn shifts(scale: f32) -> Vec<f32> {
        let mut out: Vec<f32> = (0..=64).map(|k| k as f32 / 64.0).collect();
        for n in 0..4 {
            for half in [0.499_f32, 0.4995, 0.5, 0.501] {
                out.push((n as f32 + half) / scale);
            }
        }
        out.extend([1.0 / 3.0, 2.0 / 3.0, 3.7, 0.666, 0.6667, 101.37]);
        out
    }

    #[test]
    fn a_card_drawn_at_no_size_draws_no_frame() {
        // A degenerate transformation has no inverse: nothing of the frame
        // is drawn (no NaN, no assertion), what the card holds still is.
        let bg = Color::from_rgba(0.086, 0.094, 0.118, 0.85);
        let colors = FrameColors::new(true, bg);
        for t in [Transformation::scale(0.0), Transformation::scale(f32::NAN)] {
            let r = draw_moved(Size::new(200.0, 100.0), 1.5, 1.0, t, bg, colors, Shadow::default());
            assert!(r.quads().iter().all(|(_, b)| *b == Background::Color(FILL)), "{:?}", r.drawn);
        }
        // A scale that is no number puts nothing off the grid.
        for scale in [0.0_f32, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(on_grid(3.4, scale), 3.0);
        }
        // 1.75 is not rounded through its inverse.
        assert_eq!(on_grid(4.0, 1.75), 4.0);
    }

    #[test]
    fn each_line_is_one_physical_pixel_wherever_the_card_is() {
        let cards = [Size::new(320.0, 400.0), Size::new(321.0, 401.0), Size::new(750.0, 475.0), Size::new(228.0, 171.0)];
        let bg = Color::from_rgba(0.965, 0.973, 0.988, 0.78);
        let colors = FrameColors::new(false, bg);
        for scale in SCALES {
            for size in cards {
                for (opacity, faded) in [(1.0, false), (0.6, true)] {
                    for shift in shifts(scale) {
                        let to = Vector::new(24.0 + shift, 8.0 + shift * 0.7);
                        let t = Transformation::translate(to.x, to.y);
                        let r = draw_moved(size, scale, opacity, t, bg, colors, Shadow::default());
                        let card = Rectangle::new([to.x, to.y].into(), size);
                        let what = format!("scale={scale} size={size:?} shift={shift} faded={faded}");
                        assert_one_and_one(&r, scale, card, RADIUS, faded, bg, colors, &what);
                    }
                }
            }
        }
    }

    #[test]
    fn the_frame_stays_on_the_grid_while_the_card_pops_in() {
        // The switcher's pop-in: drawn from 92 % (and past 100 % with a
        // spring) about its center, faded in at first.
        let size = Size::new(600.0, 220.0);
        let bg = Color::from_rgba(0.086, 0.094, 0.118, 0.85);
        let colors = FrameColors::new(true, bg);
        let shadow =
            Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.4), offset: Vector::new(0.0, 10.0), blur_radius: 24.0 };
        let mut zooms: Vec<f32> = (0..=40).map(|k| 0.92 + 0.002 * k as f32).collect();
        zooms.extend([1.003, 1.0125, 1.02]);
        for scale in SCALES {
            for at in [Vector::new(0.0, 0.0), Vector::new(660.0, 333.0), Vector::new(24.6, 101.7)] {
                for zoom in &zooms {
                    for (opacity, faded) in [(1.0, false), (0.55, true)] {
                        let (cx, cy) = (size.width * 0.5, size.height * 0.5);
                        let t = Transformation::translate(at.x, at.y)
                            * Transformation::translate(cx, cy)
                            * Transformation::scale(*zoom)
                            * Transformation::translate(-cx, -cy);
                        let r = draw_moved(size, scale, opacity, t, bg, colors, shadow);
                        let card = Rectangle::new([0.0, 0.0].into(), size) * t;
                        let what = format!("scale={scale} at={at:?} zoom={zoom} faded={faded}");
                        assert_one_and_one(&r, scale, card, RADIUS * zoom, faded, bg, colors, &what);
                        // What the card holds goes as it is told, between pixels.
                        let fill = r.quads().into_iter().find(|(_, b)| *b == Background::Color(FILL)).unwrap().0;
                        assert_eq!(fill.bounds, card, "{what}");
                        // Its shadow, as large as the card is drawn, off the grid.
                        let (q, _) = r.quads()[0];
                        assert!(!q.snap, "{what}");
                        let (a, b) = (q.bounds, card);
                        assert!(
                            [a.x - b.x, a.y - b.y, a.width - b.width, a.height - b.height].iter().all(|d| d.abs() < 1e-3),
                            "{what}: shadow at {a:?}"
                        );
                        assert!((q.shadow.offset.y - 10.0 * zoom).abs() < 1e-4, "{what}");
                        assert!((q.shadow.blur_radius - 24.0 * zoom).abs() < 1e-4, "{what}");
                    }
                }
            }
        }
    }

    /// On the popups' material: the line, one physical pixel, and inside it
    /// the lens's light instead of the rim, in the frame's layer.
    #[test]
    fn on_the_material_the_lens_is_the_rim() {
        let size = Size::new(340.0, 593.0);
        let card = Rectangle::new([0.0, 0.0].into(), size);
        let bg = Color::from_rgba(246.0 / 255.0, 246.0 / 255.0, 246.0 / 255.0, 0.335);
        let colors = FrameColors { outer: Color { a: 0.08, ..Color::BLACK }, inner: Color { a: 0.34, ..Color::WHITE } };
        for scale in [1.0, 1.25, 1.5, 1.6, 2.0] {
            let px = 1.0 / scale;
            for tone in [0.0, 0.4, 1.0] {
                let mut framed: cosmic::iced::Element<'_, (), (), Recorder> =
                    Framed::new(cosmic::iced::Element::new(Filler), bg, 36.0, colors, Shadow::default()).lens(tone).into();
                let mut r = Recorder::default();
                let mut tree = Tree::new(&framed);
                let node = framed.as_widget_mut().layout(&mut tree, &r, &layout::Limits::new(Size::ZERO, size));
                let style = renderer::Style { scale_factor: f64::from(scale), ..renderer::Style::default() };
                framed.as_widget().draw(&tree, &mut r, &(), &style, Layout::new(&node), mouse::Cursor::Unavailable, &card);
                let quads = r.quads();
                assert!(quads.iter().all(|(q, _)| q.border.color != colors.inner), "no rim: {quads:?}");
                let line: Vec<_> = quads.iter().filter(|(q, _)| q.border.color == colors.outer).collect();
                assert_eq!(line.len(), 1);
                assert!((line[0].0.border.width * scale - 1.0).abs() < 1e-4, "the line keeps to its pixel");
                let layer = r.drawn.iter().position(|d| matches!(d, Drawn::Layer(_))).unwrap();
                let end = r.drawn.iter().position(|d| *d == Drawn::LayerEnd).unwrap();
                let images: Vec<(Rectangle, f32)> = r.drawn[layer..end]
                    .iter()
                    .filter_map(|d| if let Drawn::Image(b, o) = d { Some((*b, *o)) } else { None })
                    .collect();
                assert_eq!(images.len(), if tone == 0.4 { 16 } else { 8 }, "{scale} {tone}");
                let inner = card.shrink(px);
                for (b, _) in &images {
                    assert!(
                        b.x >= inner.x - 1e-3 && b.y >= inner.y - 1e-3 && b.x + b.width <= inner.x + inner.width + 1e-3,
                        "{scale}: {b:?} inside {inner:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_frame_is_over_what_the_card_holds_and_the_shadow_is_unchanged() {
        let size = Size::new(320.0, 400.0);
        let card = Rectangle::new([0.0, 0.0].into(), size);
        let bg = Color::from_rgba(0.965, 0.973, 0.988, 0.78);
        let colors = FrameColors::new(false, bg);
        let shadow =
            Shadow { color: Color::from_rgba(0.05, 0.08, 0.14, 0.24), offset: Vector::new(0.0, 10.0), blur_radius: 24.0 };
        for scale in SCALES {
            let px = 1.0 / scale;
            let r = draw_card(size, scale, 1.0, bg, colors, shadow);
            let d = &r.drawn;
            assert_eq!(d.len(), 7, "{d:?}");
            // The shadow, where the card was, as it was, and nothing else.
            let Drawn::Quad(q, b) = &d[0] else { panic!("{d:?}") };
            assert_eq!((q.bounds, q.shadow, q.border.width, q.snap), (card, shadow, 0.0, false));
            assert_eq!(*b, Background::Color(Color::TRANSPARENT));
            // The panel, with its opacity, inside the line.
            let Drawn::Quad(q, b) = &d[1] else { panic!("{d:?}") };
            assert_eq!((q.bounds, q.border.width, q.shadow, q.snap), (card.shrink(px), 0.0, Shadow::default(), true));
            assert_eq!(*b, Background::Color(bg));
            // What the card holds.
            assert!(matches!(&d[2], Drawn::Quad(_, Background::Color(c)) if *c == FILL));
            // The frame over it, in a layer of its own.
            assert!(matches!(&d[3], Drawn::Layer(l) if l.contains(card.position()) && l.width > card.width));
            let Drawn::Quad(q, b) = &d[4] else { panic!("{d:?}") };
            assert_eq!((q.bounds, q.border.color, q.snap), (card, colors.outer, true));
            assert!((q.border.width * scale - 1.5).abs() < 1e-4);
            assert_eq!(*b, Background::Color(Color::TRANSPARENT));
            let Drawn::Quad(q, b) = &d[5] else { panic!("{d:?}") };
            assert_eq!((q.bounds, q.border.color, q.snap), (card.shrink(px), colors.inner, true));
            assert!((q.border.width * scale - 1.0).abs() < 1e-4);
            assert_eq!(*b, Background::Color(Color::TRANSPARENT));
            assert_eq!(d[6], Drawn::LayerEnd);
        }
        // A card without a shadow draws none.
        let r = draw_card(size, 1.0, 1.0, bg, colors, Shadow::default());
        assert_eq!(r.quads().len(), 4);
        // Nor does a card out of sight draw anything of its own.
        let mut gone: cosmic::iced::Element<'_, (), (), Recorder> =
            Framed::new(cosmic::iced::Element::new(Filler), bg, RADIUS, colors, shadow).into();
        let mut r = Recorder::default();
        let mut tree = Tree::new(&gone);
        let node = gone.as_widget_mut().layout(&mut tree, &r, &layout::Limits::new(Size::ZERO, size));
        let away = Rectangle::new([900.0, 900.0].into(), size);
        gone.as_widget().draw(&tree, &mut r, &(), &renderer::Style::default(), Layout::new(&node), mouse::Cursor::Unavailable, &away);
        assert_eq!(r.quads().len(), 1, "only the content draws: {:?}", r.drawn);
    }

    #[test]
    fn faded_by_the_app_the_line_keeps_to_its_pixel() {
        let size = Size::new(268.0, 200.0);
        let bg = Color::from_rgba(0.125, 0.141, 0.180, 0.94);
        let colors = FrameColors::new(true, bg);
        for scale in SCALES {
            let line = |r: &Recorder| r.quads().iter().find(|(q, _)| q.border.color == colors.outer).unwrap().0.border.width;
            assert!((line(&draw_card(size, scale, 1.0, bg, colors, Shadow::default())) * scale - 1.5).abs() < 1e-4);
            assert!((line(&draw_card(size, scale, 0.4, bg, colors, Shadow::default())) * scale - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn a_framed_card_lays_out_as_its_content() {
        use cosmic::iced::widget::{Space, container};
        type El<'a> = cosmic::iced::Element<'a, (), cosmic::Theme, Recorder>;
        let limits = layout::Limits::new(Size::ZERO, Size::new(1920.0, 1080.0));
        let renderer = Recorder::default();
        for (width, pad) in [(320.0, 0.0), (268.0, 14.0), (750.0, 6.0)] {
            let make = || container(Space::new().width(200.0).height(96.0)).width(width).padding(pad).clip(true);
            let mut plain: El<'_> = make().into();
            let mut card: El<'_> =
                Framed::new(make(), Color::WHITE, 22.0, FrameColors::new(false, Color::WHITE), Shadow::default()).into();
            let mut t1 = Tree::new(&plain);
            let mut t2 = Tree::new(&card);
            let a = plain.as_widget_mut().layout(&mut t1, &renderer, &limits);
            let b = card.as_widget_mut().layout(&mut t2, &renderer, &limits);
            assert_eq!(a.bounds(), b.bounds());
            assert_eq!(a.children()[0].bounds(), b.children()[0].bounds());
        }
    }

    /// A content that answers each question in its own way and notes what
    /// it was asked, to see the frame hand everything to it.
    struct Probe {
        log: Rc<RefCell<Vec<String>>>,
        id: Option<Id>,
    }

    impl Probe {
        fn note(&self, what: impl Into<String>) {
            self.log.borrow_mut().push(what.into());
        }
    }

    impl Widget<(), (), Recorder> for Probe {
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<u32>()
        }
        fn state(&self) -> tree::State {
            tree::State::new(7_u32)
        }
        fn children(&self) -> Vec<Tree> {
            vec![Tree::empty(), Tree::empty()]
        }
        fn diff(&mut self, _tree: &mut Tree) {
            self.note("diff");
        }
        fn size(&self) -> Size<Length> {
            Size::new(Length::Fixed(130.0), Length::Shrink)
        }
        fn size_hint(&self) -> Size<Length> {
            Size::new(Length::FillPortion(3), Length::Fixed(41.0))
        }
        fn layout(&mut self, _tree: &mut Tree, _renderer: &Recorder, _limits: &layout::Limits) -> layout::Node {
            layout::Node::new(Size::new(130.0, 41.0))
        }
        fn draw(
            &self,
            _tree: &Tree,
            _renderer: &mut Recorder,
            _theme: &(),
            _style: &renderer::Style,
            _layout: Layout<'_>,
            _cursor: mouse::Cursor,
            _viewport: &Rectangle,
        ) {
        }
        fn operate(&mut self, _tree: &mut Tree, layout: Layout<'_>, _renderer: &Recorder, operation: &mut dyn Operation) {
            self.note("operate");
            operation.container(self.id.as_ref(), layout.bounds());
        }
        fn update(
            &mut self,
            _tree: &mut Tree,
            _event: &Event,
            _layout: Layout<'_>,
            _cursor: mouse::Cursor,
            _renderer: &Recorder,
            _clipboard: &mut dyn Clipboard,
            shell: &mut Shell<'_, ()>,
            _viewport: &Rectangle,
        ) {
            self.note("update");
            shell.publish(());
            shell.capture_event();
        }
        fn mouse_interaction(
            &self,
            _tree: &Tree,
            _layout: Layout<'_>,
            _cursor: mouse::Cursor,
            _viewport: &Rectangle,
            _renderer: &Recorder,
        ) -> mouse::Interaction {
            mouse::Interaction::Grab
        }
        fn overlay<'b>(
            &'b mut self,
            _tree: &'b mut Tree,
            _layout: Layout<'b>,
            _renderer: &Recorder,
            _viewport: &Rectangle,
            translation: Vector,
        ) -> Option<overlay::Element<'b, (), (), Recorder>> {
            self.note(format!("overlay {} {}", translation.x, translation.y));
            None
        }
        fn drag_destinations(
            &self,
            _tree: &Tree,
            _layout: Layout<'_>,
            _renderer: &Recorder,
            _dnd_rectangles: &mut DndDestinationRectangles,
        ) {
            self.note("drag_destinations");
        }
        fn id(&self) -> Option<Id> {
            self.id.clone()
        }
        fn set_id(&mut self, id: Id) {
            self.note("set_id");
            self.id = Some(id);
        }
    }

    /// Counts the containers an operation is shown, and where.
    struct Containers(Vec<(Option<Id>, Rectangle)>);

    impl Operation for Containers {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }
        fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
            self.0.push((id.cloned(), bounds));
        }
    }

    #[test]
    fn everything_but_the_drawing_is_the_contents() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let probe = Probe { log: log.clone(), id: Some(Id::new("probe")) };
        let colors = FrameColors::new(true, Color::BLACK);
        let mut card = Framed::new(cosmic::iced::Element::new(probe), Color::BLACK, 22.0, colors, Shadow::default());
        let renderer = Recorder::default();
        let w: &mut dyn Widget<(), (), Recorder> = &mut card;

        assert_eq!(w.tag(), tree::Tag::of::<u32>());
        assert_eq!(*w.state().downcast_ref::<u32>(), 7);
        assert_eq!(w.children().len(), 2);
        assert_eq!(w.size(), Size::new(Length::Fixed(130.0), Length::Shrink));
        assert_eq!(w.size_hint(), Size::new(Length::FillPortion(3), Length::Fixed(41.0)));
        assert_eq!(w.id(), Some(Id::new("probe")));
        w.set_id(Id::new("again"));
        assert_eq!(w.id(), Some(Id::new("again")));

        let mut tree = Tree::empty();
        w.diff(&mut tree);
        let node = w.layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(800.0, 600.0)));
        assert_eq!(node.size(), Size::new(130.0, 41.0));
        let layout = Layout::new(&node);

        let mut seen = Containers(Vec::new());
        w.operate(&mut tree, layout, &renderer, &mut seen);
        assert_eq!(seen.0, vec![(Some(Id::new("again")), Rectangle::new([0.0, 0.0].into(), Size::new(130.0, 41.0)))]);

        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        let event = Event::Mouse(mouse::Event::CursorLeft);
        let viewport = Rectangle::new([0.0, 0.0].into(), Size::new(800.0, 600.0));
        w.update(
            &mut tree,
            &event,
            layout,
            mouse::Cursor::Unavailable,
            &renderer,
            &mut cosmic::iced::advanced::clipboard::Null,
            &mut shell,
            &viewport,
        );
        assert!(shell.is_event_captured());
        drop(shell);
        assert_eq!(messages, vec![()]);

        assert_eq!(
            w.mouse_interaction(&tree, layout, mouse::Cursor::Unavailable, &viewport, &renderer),
            mouse::Interaction::Grab
        );
        assert!(w.overlay(&mut tree, layout, &renderer, &viewport, Vector::new(3.0, 4.0)).is_none());
        w.drag_destinations(&tree, layout, &renderer, &mut DndDestinationRectangles::new());

        assert_eq!(
            *log.borrow(),
            ["set_id", "diff", "operate", "update", "overlay 3 4", "drag_destinations"].map(String::from).to_vec()
        );
    }
}
