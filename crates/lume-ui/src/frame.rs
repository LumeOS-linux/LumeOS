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
//! The lines are quads on the pixel grid (`snap`), so they are one physical
//! pixel at any scale, whatever the card's position or a translation. The
//! shadow goes in a quad of its own: the shader snaps a quad by the corner of
//! its shadow, which at a fractional scale is not on the grid.

use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::operation::Operation;
use cosmic::iced::advanced::widget::tree::{self, Tree};
use cosmic::iced::advanced::widget::{Id, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, overlay};
use cosmic::iced::{Background, Border, Color, Event, Length, Rectangle, Shadow, Size, Vector, mouse};

use crate::palette::FrameColors;

/// The width of one physical pixel in logical pixels at `scale`.
pub fn physical_px(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 { 1.0 / scale } else { 1.0 }
}

/// Where the frame's quads go, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameGeometry {
    /// The card itself: the line.
    pub outer: Rectangle,
    pub outer_radius: f32,
    /// The line's width: see [`FrameGeometry::new`].
    pub line_width: f32,
    /// One physical pixel in from the card: the rim, and the panel.
    pub inner: Rectangle,
    pub inner_radius: f32,
    pub rim_width: f32,
}

impl FrameGeometry {
    /// The frame of a card at `bounds` with corners of `radius`, at `scale`.
    ///
    /// The rim's corners are the line's, one physical pixel in (its radius
    /// one pixel less), so the two are one band with no gap at the corners.
    /// The line is one and a half pixels wide under the rim: on a straight
    /// edge the rim covers that half pixel, and at a corner, where the
    /// edges of both are smoothed over the same pixels, the line stays
    /// opaque under the rim's smoothing instead of letting the panel show
    /// between the two. `faded` (a group fade drawn by the app, where the
    /// rim no longer covers it) keeps the line to its own pixel, so nothing
    /// of it shows through the rim.
    pub fn new(bounds: Rectangle, radius: f32, scale: f32, faded: bool) -> Self {
        let px = physical_px(scale);
        let half = (bounds.width.min(bounds.height) * 0.5).max(0.0);
        let outer_radius = radius.clamp(0.0, half);
        let inner = Rectangle {
            x: bounds.x + px,
            y: bounds.y + px,
            width: (bounds.width - 2.0 * px).max(0.0),
            height: (bounds.height - 2.0 * px).max(0.0),
        };
        let line = if faded { px } else { 1.5 * px };
        Self {
            outer: bounds,
            outer_radius,
            line_width: line.min(half),
            inner,
            inner_radius: (outer_radius - px).max(0.0),
            rim_width: px.min((inner.width.min(inner.height) * 0.5).max(0.0)),
        }
    }
}

/// Draws a card's shadow and its panel (`background`, with the opacity it
/// has), under what the card holds.
pub fn draw_panel<R: renderer::Renderer>(renderer: &mut R, g: &FrameGeometry, background: Color, shadow: Shadow) {
    if shadow.color.a > 0.0 {
        // Where the old card was, as it was (not on the grid): it is drawn
        // only outside the quad, so nothing of it is seen in the card.
        renderer.fill_quad(
            renderer::Quad {
                bounds: g.outer,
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

/// Draws a card's frame, over what it holds.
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
        if g.inner.width > 0.0 && g.inner.height > 0.0 {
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

/// A card: `content` (a container that lays it out and clips it) over its
/// panel and in its frame. Everything but the drawing is the content's.
pub struct Framed<'a, Message, Theme = cosmic::Theme, R = cosmic::Renderer> {
    content: cosmic::iced::Element<'a, Message, Theme, R>,
    background: Color,
    radius: f32,
    colors: FrameColors,
    shadow: Shadow,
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
        Self { content: content.into(), background, radius, colors, shadow }
    }
}

impl<Message, Theme, R: renderer::Renderer> Widget<Message, Theme, R> for Framed<'_, Message, Theme, R> {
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
        let shown = bounds.width > 0.0 && bounds.height > 0.0 && bounds.intersects(viewport);
        let g = FrameGeometry::new(bounds, self.radius, style.scale_factor as f32, renderer.opacity() < 1.0);
        if shown {
            draw_panel(renderer, &g, self.background, self.shadow);
        }
        self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
        if shown {
            draw_lines(renderer, &g, self.colors);
        }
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

    fn id(&self) -> Option<Id> {
        self.content.as_widget().id()
    }

    fn set_id(&mut self, id: Id) {
        self.content.as_widget_mut().set_id(id);
    }
}

impl<'a, Message: 'a, Theme: 'a, R: renderer::Renderer + 'a> From<Framed<'a, Message, Theme, R>>
    for cosmic::iced::Element<'a, Message, Theme, R>
{
    fn from(framed: Framed<'a, Message, Theme, R>) -> Self {
        cosmic::iced::Element::new(framed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{FRAME_LINE_DARK, FRAME_LINE_LIGHT, Palette, over, popup_alpha};

    /// Records the quads, with the opacity in force as the wgpu renderer
    /// applies it.
    #[derive(Debug, Clone, PartialEq)]
    enum Drawn {
        Quad(renderer::Quad, Background),
        Layer(Rectangle),
        LayerEnd,
    }

    #[derive(Default)]
    struct Recorder {
        drawn: Vec<Drawn>,
        opacity: Vec<f32>,
    }

    impl Recorder {
        fn quads(&self) -> Vec<(renderer::Quad, Background)> {
            self.drawn.iter().filter_map(|d| if let Drawn::Quad(q, b) = d { Some((*q, *b)) } else { None }).collect()
        }
    }

    impl renderer::Renderer for Recorder {
        fn start_layer(&mut self, bounds: Rectangle) {
            self.drawn.push(Drawn::Layer(bounds));
        }
        fn end_layer(&mut self) {
            self.drawn.push(Drawn::LayerEnd);
        }
        fn start_transformation(&mut self, _transformation: cosmic::iced::Transformation) {}
        fn end_transformation(&mut self) {}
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

    const SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];

    /// The pixels the wgpu quad shader covers with a snapped quad at
    /// `scale`, moved by `shift` (a translation): `[x0, y0, x1, y1]`, the
    /// edges rounded as in `solid_vs_main`.
    fn snapped(r: Rectangle, scale: f32, shift: f32) -> [f32; 4] {
        let round = |v: f32| (v + 0.001).round();
        let (x, y) = ((r.x + shift) * scale, (r.y + shift) * scale);
        [round(x), round(y), round(x + r.width * scale), round(y + r.height * scale)]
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
                    assert!((p.card.bg.a - popup_alpha(opacity, blur)).abs() < 1e-6, "{what}");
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
    fn each_line_is_one_physical_pixel_at_every_scale() {
        let cards = [
            (Rectangle::new([24.0, 8.0].into(), [320.0, 400.0].into()), 22.0),
            (Rectangle::new([25.0, 9.0].into(), [321.0, 401.0].into()), 18.0),
            (Rectangle::new([24.6, 14.0].into(), [750.0, 475.0].into()), 27.0),
            (Rectangle::new([0.0, 0.0].into(), [228.0, 171.0].into()), 14.0),
        ];
        for scale in SCALES {
            for (card, radius) in cards {
                for faded in [false, true] {
                    let g = FrameGeometry::new(card, radius, scale, faded);
                    // Same card: what it lays out, takes clicks on, its radius.
                    assert_eq!(g.outer, card);
                    assert_eq!(g.outer_radius, radius);
                    // The rim: one physical pixel, one physical pixel in.
                    assert!((g.rim_width * scale - 1.0).abs() < 1e-4, "scale={scale}");
                    assert!(((g.outer_radius - g.inner_radius) * scale - 1.0).abs() < 1e-4);
                    let line = if faded { 1.0 } else { 1.5 };
                    assert!((g.line_width * scale - line).abs() < 1e-4, "scale={scale} faded={faded}");
                    // On the pixel grid, wherever the card is put.
                    for shift in [0.0_f32, 0.25, 0.5, 1.0, 3.7] {
                        let o = snapped(g.outer, scale, shift);
                        let i = snapped(g.inner, scale, shift);
                        assert_eq!(i[0] - o[0], 1.0, "scale={scale} shift={shift} {card:?}");
                        assert_eq!(i[1] - o[1], 1.0, "scale={scale} shift={shift} {card:?}");
                        assert_eq!(o[2] - i[2], 1.0, "scale={scale} shift={shift} {card:?}");
                        assert_eq!(o[3] - i[3], 1.0, "scale={scale} shift={shift} {card:?}");
                    }
                }
            }
        }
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
            use renderer::Renderer as _;
            renderer.fill_quad(renderer::Quad { bounds: layout.bounds(), ..renderer::Quad::default() }, FILL);
        }
    }

    /// Draws a card of `size` at the origin with `Filler` in it, at `scale`
    /// and `opacity`.
    fn draw_card(size: Size, scale: f32, opacity: f32, bg: Color, colors: FrameColors, shadow: Shadow) -> Recorder {
        use renderer::Renderer as _;
        let mut card: cosmic::iced::Element<'_, (), (), Recorder> = Framed::new(cosmic::iced::Element::new(Filler), bg, 22.0, colors, shadow).into();
        let mut r = Recorder::default();
        let mut tree = Tree::new(&card);
        let node = card.as_widget_mut().layout(&mut tree, &r, &layout::Limits::new(Size::ZERO, size));
        let style = renderer::Style { scale_factor: scale as f64, ..renderer::Style::default() };
        let viewport = Rectangle::new([0.0, 0.0].into(), size);
        r.start_opacity(opacity);
        card.as_widget().draw(&tree, &mut r, &(), &style, Layout::new(&node), mouse::Cursor::Unavailable, &viewport);
        r.end_opacity();
        r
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
}
