// SPDX-License-Identifier: GPL-3.0-or-later
//! Relief: the depth of what sits on a popup's glass (F70, the approved
//! preview's `.novo` rules), drawn by the client, never by lume-comp's shader.
//! A plate with a top-to-bottom gradient, a one-physical-pixel specular
//! crescent along its top (and a fainter one along its bottom) that follows
//! the corners and fades in them, a light ring inside its edge, a dark wire
//! outside it and up to two short shadows. What CSS does with `inset`
//! shadows is drawn here as those crescents (see `rim`): iced draws one
//! shadow per quad, outside it.
//!
//! All of it is drawn inside a popup's card, over it: the card's own opacity
//! (Settings > Appearance > Popup transparency) stays what lume-comp reads.

use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::image;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::operation::Operation;
use cosmic::iced::advanced::widget::tree::{self, Tree};
use cosmic::iced::advanced::widget::{Id, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, overlay};
use cosmic::iced::gradient::Linear;
use cosmic::iced::{
    Background, Border, Color, Event, Gradient, Length, Radians, Rectangle, Shadow, Size, Vector, mouse,
};

use crate::frame::{in_window, physical_px};

/// The depth of a plate on the glass (see the module).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Relief {
    /// Top, middle (at `mid` of the height) and bottom of its gradient.
    pub fill: [Color; 3],
    pub mid: f32,
    /// One physical pixel just inside the edge.
    pub ring: Color,
    /// One physical pixel along the top and along the bottom, inside,
    /// following the corners and fading in them: the specular light (or a
    /// concave shade).
    pub top: Color,
    pub bottom: Color,
    /// One physical pixel just outside the edge.
    pub wire: Color,
    /// Short shadows under it.
    pub shadows: [Shadow; 2],
}

impl Relief {
    /// Its gradient, top to bottom.
    pub fn background(&self) -> Background {
        Background::Gradient(Gradient::Linear(
            Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.0, self.fill[0])
                .add_stop(self.mid.clamp(0.01, 0.99), self.fill[1])
                .add_stop(1.0, self.fill[2]),
        ))
    }

    /// The same relief in `fill` (top, middle, bottom) instead: a hovered or
    /// a lit plate.
    #[must_use]
    pub fn filled(mut self, fill: [Color; 3]) -> Relief {
        self.fill = fill;
        self
    }
}

/// The specular light along a plate's top (and its shade or light along the
/// bottom), the approved preview's `novo_arc`: the plate less itself moved
/// one physical pixel down (up, for the bottom), so a crescent that follows
/// the corners, in the colour at its strength along x ([`ramp`]). On a disc
/// it is an arc of about 120° that thins out and fades; on a capsule the line
/// runs into the corners and fades there the same way.
///
/// The corners are drawn as images, rasterized once (see [`Piece`]); the
/// straight part between them, as a quad one physical pixel tall. Both are
/// placed in the window's physical pixels, a quarter pixel the finest.
mod rim {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use cosmic::iced::advanced::image;
    use cosmic::iced::advanced::renderer;
    use cosmic::iced::{Background, Border, Color, Rectangle, Shadow};

    /// Down from the top of a corner's arc, the angle the light is full to,
    /// and the one it is gone at.
    const FULL: f32 = 40.0 * std::f32::consts::PI / 180.0;
    const GONE: f32 = 70.0 * std::f32::consts::PI / 180.0;

    /// The light's strength at `d` in from the nearer side of a plate with
    /// corners of `radius`: none up to where the arc is at [`GONE`] from its
    /// top, full from where it is at [`FULL`], linear between.
    pub(super) fn ramp(d: f32, radius: f32) -> f32 {
        let gone = radius * (1.0 - GONE.sin());
        let full = radius * (1.0 - FULL.sin());
        if d <= gone {
            0.0
        } else if d >= full {
            1.0
        } else {
            (d - gone) / (full - gone)
        }
    }

    /// How far in from the top (or the bottom) the edge of a plate with
    /// corners of `radius` is, `d` in from its nearer side.
    pub(super) fn sag(d: f32, radius: f32) -> f32 {
        if d >= radius {
            0.0
        } else if d <= 0.0 {
            radius
        } else {
            let a = radius - d;
            radius - (radius * radius - a * a).max(0.0).sqrt()
        }
    }

    /// To the quarter physical pixel.
    fn quarter(v: f32) -> f32 {
        (v * 4.0).round() / 4.0
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub(super) enum Corner {
        TopLeft,
        TopRight,
        BottomLeft,
        BottomRight,
    }

    /// One corner of a crescent, in physical pixels: its top-left pixel at
    /// (`x`, `y`), `width` × `rows`. It is the top-left one, flipped for the
    /// others: one transparent pixel past the plate's side and edge, the
    /// plate's corner `fx` and `fy` past that, an arc of `radius`.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(super) struct Piece {
        pub corner: Corner,
        pub radius: f32,
        pub fx: f32,
        pub fy: f32,
        pub width: u32,
        pub rows: u32,
        pub x: i32,
        pub y: i32,
    }

    /// Where a crescent goes, in physical pixels: its two corners and the
    /// straight line between them (one pixel tall).
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(super) struct Placed {
        pub corners: Option<[Piece; 2]>,
        pub line: Option<Rectangle>,
    }

    /// The rows a corner of `radius` takes with its edge `fy` into its
    /// second row: the arc down to where the light is gone, the pixel under
    /// it, and a transparent row on each side.
    fn rows(radius: f32, fy: f32) -> u32 {
        (2.0 + fy + radius * (1.0 - GONE.cos())).ceil() as u32 + 1
    }

    /// The crescent along the top (`top`) or the bottom of the plate at `b`
    /// with corners of `radius`, all in physical pixels.
    pub(super) fn place(b: Rectangle, radius: f32, top: bool) -> Placed {
        let (x0, x1) = (quarter(b.x), quarter(b.x + b.width));
        let (y0, y1) = (quarter(b.y), quarter(b.y + b.height));
        let radius = quarter(radius.clamp(0.0, (x1 - x0).min(y1 - y0) / 2.0));
        let line_y = if top { y0 } else { y1 - 1.0 };
        if radius < 2.0 {
            // Too small an arc to follow: the straight part alone.
            let width = x1 - x0 - 2.0 * radius;
            let line = (width > 0.0).then_some(Rectangle { x: x0 + radius, y: line_y, width, height: 1.0 });
            return Placed { corners: None, line };
        }
        // The left corner from one pixel before the plate, up to a whole
        // pixel at its arc's end; the right one mirrored.
        let fx_l = x0 - x0.floor();
        let left_x = x0.floor() as i32 - 1;
        let width_l = (fx_l + radius).floor() as u32 + 1;
        let seam_l = left_x + width_l as i32;
        let fx_r = x1.ceil() - x1;
        let right_end = x1.ceil() as i32 + 1;
        let mut width_r = (fx_r + radius).floor() as u32 + 1;
        if right_end - (width_r as i32) < seam_l {
            // A disc: the right corner stops where the left one does.
            width_r = (right_end - seam_l).max(0) as u32;
        }
        let seam_r = right_end - width_r as i32;
        let (fy, y) = if top {
            let fy = y0 - y0.floor();
            (fy, y0.floor() as i32 - 1)
        } else {
            let fy = y1.ceil() - y1;
            (fy, y1.ceil() as i32 + 1 - rows(radius, fy) as i32)
        };
        let rows = rows(radius, fy);
        let (cl, cr) = if top { (Corner::TopLeft, Corner::TopRight) } else { (Corner::BottomLeft, Corner::BottomRight) };
        let piece = |corner, fx, width, x| Piece { corner, radius, fx, fy, width, rows, x, y };
        let line = (seam_r > seam_l).then_some(Rectangle {
            x: seam_l as f32,
            y: line_y,
            width: (seam_r - seam_l) as f32,
            height: 1.0,
        });
        Placed { corners: Some([piece(cl, fx_l, width_l, left_x), piece(cr, fx_r, width_r, seam_r)]), line }
    }

    /// How much of each pixel of `p` the crescent covers, at its strength,
    /// row by row: the column at `d` in from the side has the pixel's band
    /// from its edge, `sag` down. Eight samples across each pixel.
    pub(super) fn coverage(p: &Piece) -> Vec<f32> {
        const SUB: u32 = 8;
        let (w, h) = (p.width as usize, p.rows as usize);
        let mut a = vec![0.0f32; w * h];
        for i in 0..p.width {
            for k in 0..SUB {
                let d = i as f32 + (k as f32 + 0.5) / SUB as f32 - (1.0 + p.fx);
                let strength = ramp(d, p.radius);
                if d < 0.0 || strength <= 0.0 {
                    continue;
                }
                let top = 1.0 + p.fy + sag(d, p.radius);
                let first = top.floor().max(0.0) as usize;
                for j in first..(first + 2).min(h) {
                    let over = ((j as f32 + 1.0).min(top + 1.0) - (j as f32).max(top)).max(0.0);
                    a[j * w + i as usize] += strength * over / SUB as f32;
                }
            }
        }
        // The other corners are this one flipped.
        let flip_x = matches!(p.corner, Corner::TopRight | Corner::BottomRight);
        let flip_y = matches!(p.corner, Corner::BottomLeft | Corner::BottomRight);
        if !(flip_x || flip_y) {
            return a;
        }
        let mut out = vec![0.0f32; w * h];
        for j in 0..h {
            for i in 0..w {
                let (si, sj) = (if flip_x { w - 1 - i } else { i }, if flip_y { h - 1 - j } else { j });
                out[j * w + i] = a[sj * w + si];
            }
        }
        out
    }

    /// What tells two rasterized corners apart: the colour's alpha is the
    /// image's opacity, so a tone turning (white 0.85 to 0.22) needs none new.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    struct Key {
        corner: Corner,
        quarters: [u32; 3],
        width: u32,
        rgb: [u8; 3],
    }

    /// The corners rasterized: at most [`CAP`], the least recently drawn
    /// going first. The GPU's copy of one not drawn for a while is dropped
    /// by the renderer's image cache on its own.
    struct Cache {
        map: HashMap<Key, (image::Handle, u64)>,
        tick: u64,
        bytes: usize,
    }

    const CAP: usize = 128;

    thread_local! {
        static CACHE: RefCell<Cache> = RefCell::new(Cache { map: HashMap::new(), tick: 0, bytes: 0 });
    }

    fn rgb8(c: Color) -> [u8; 3] {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        [q(c.r), q(c.g), q(c.b)]
    }

    /// The image of `p` in `rgb`.
    fn image_of(p: &Piece, rgb: [u8; 3]) -> image::Handle {
        let key = Key {
            corner: p.corner,
            quarters: [(p.radius * 4.0) as u32, (p.fx * 4.0) as u32, (p.fy * 4.0) as u32],
            width: p.width,
            rgb,
        };
        CACHE.with_borrow_mut(|c| {
            c.tick += 1;
            let tick = c.tick;
            if let Some((handle, used)) = c.map.get_mut(&key) {
                *used = tick;
                return handle.clone();
            }
            if c.map.len() >= CAP
                && let Some(oldest) = c.map.iter().min_by_key(|(_, (_, used))| *used).map(|(k, _)| *k)
            {
                c.map.remove(&oldest);
                c.bytes -= (oldest.width * rows(oldest.quarters[0] as f32 / 4.0, oldest.quarters[2] as f32 / 4.0)) as usize * 4;
            }
            let mut pixels = Vec::with_capacity((p.width * p.rows) as usize * 4);
            for a in coverage(p) {
                pixels.extend_from_slice(&[rgb[0], rgb[1], rgb[2], (a.clamp(0.0, 1.0) * 255.0).round() as u8]);
            }
            c.bytes += pixels.len();
            log::trace!("relief: a corner of {} × {} rasterized; {} kept, {} bytes", p.width, p.rows, c.map.len() + 1, c.bytes);
            let handle = image::Handle::from_rgba(p.width, p.rows, pixels);
            c.map.insert(key, (handle.clone(), tick));
            handle
        })
    }

    /// How many corners are rasterized, and their bytes.
    #[cfg(test)]
    pub(super) fn cached() -> (usize, usize) {
        CACHE.with_borrow(|c| (c.map.len(), c.bytes))
    }

    #[cfg(test)]
    pub(super) fn forget() {
        CACHE.with_borrow_mut(|c| {
            c.map.clear();
            c.bytes = 0;
        });
    }

    /// Draws the crescent of `color` along the top (`top`) or the bottom of
    /// the plate at `b` (the window's logical pixels) with corners of
    /// `radius`, at `scale`.
    pub(super) fn draw<R>(renderer: &mut R, b: Rectangle, radius: f32, scale: f32, color: Color, top: bool)
    where
        R: renderer::Renderer + image::Renderer<Handle = image::Handle>,
    {
        if color.a <= 0.0 || !(b.width > 0.0 && b.height > 0.0) {
            return;
        }
        let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let placed = place(b * cosmic::iced::Transformation::scale(s), radius * s, top);
        let logical = |r: Rectangle| Rectangle { x: r.x / s, y: r.y / s, width: r.width / s, height: r.height / s };
        if let Some(line) = placed.line {
            renderer.fill_quad(
                renderer::Quad { bounds: logical(line), border: Border::default(), shadow: Shadow::default(), snap: false },
                Background::Color(color),
            );
        }
        let rgb = rgb8(color);
        for p in placed.corners.into_iter().flatten() {
            if p.width == 0 {
                continue;
            }
            let bounds = logical(Rectangle {
                x: p.x as f32,
                y: p.y as f32,
                width: p.width as f32,
                height: p.rows as f32,
            });
            let picture = image::Image::new(image_of(&p, rgb)).opacity(color.a).snap(true);
            renderer.draw_image(picture, bounds, bounds);
        }
    }
}

/// Draws `relief` at `bounds` with corners of `radius`, at `scale` (the
/// window's, for its physical pixels): what a [`Relieved`] draws under its
/// content, for widgets that draw their own plates (a slider's track).
pub fn draw<R>(renderer: &mut R, bounds: Rectangle, radius: f32, relief: &Relief, scale: f32)
where
    R: renderer::Renderer + image::Renderer<Handle = image::Handle>,
{
    if !(bounds.width > 0.0 && bounds.height > 0.0) {
        return;
    }
    let px = physical_px(scale);
    let radius = radius.clamp(0.0, bounds.width.min(bounds.height) / 2.0);
    for s in relief.shadows {
        if s.color.a > 0.0 {
            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    border: Border { radius: radius.into(), ..Border::default() },
                    shadow: s,
                    snap: false,
                },
                Background::Color(Color::TRANSPARENT),
            );
        }
    }
    if relief.wire.a > 0.0 {
        renderer.fill_quad(
            renderer::Quad {
                bounds: bounds.expand(px),
                border: Border { radius: (radius + px).into(), width: px, color: relief.wire },
                shadow: Shadow::default(),
                snap: false,
            },
            Background::Color(Color::TRANSPARENT),
        );
    }
    renderer.fill_quad(
        renderer::Quad {
            bounds,
            border: Border {
                radius: radius.into(),
                width: if relief.ring.a > 0.0 { px } else { 0.0 },
                color: relief.ring,
            },
            shadow: Shadow::default(),
            snap: false,
        },
        relief.background(),
    );
    if relief.top.a <= 0.0 && relief.bottom.a <= 0.0 {
        return;
    }
    // On the window's pixels, wherever the plate is drawn (moved, or larger
    // or smaller than laid out).
    let transformation = renderer.transformation();
    let (window, r) = (bounds * transformation, radius * transformation.scale_factor());
    in_window(renderer, transformation, |renderer| {
        rim::draw(renderer, window, r, scale, relief.top, true);
        rim::draw(renderer, window, r, scale, relief.bottom, false);
    });
}

/// `content` on a plate of `relief` with corners of `radius`. Everything but
/// the drawing is the content's.
pub fn relief<'a, Message>(
    content: impl Into<cosmic::Element<'a, Message>>,
    relief: Relief,
    radius: f32,
) -> Relieved<'a, Message> {
    Relieved { content: content.into(), relief, radius }
}

/// See [`relief`].
pub struct Relieved<'a, Message, Theme = cosmic::Theme, R = cosmic::Renderer> {
    content: cosmic::iced::Element<'a, Message, Theme, R>,
    relief: Relief,
    radius: f32,
}

impl<Message, Theme, R> Widget<Message, Theme, R> for Relieved<'_, Message, Theme, R>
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
        if bounds.intersects(&viewport.expand(8.0)) {
            draw(renderer, bounds, self.radius, &self.relief, style.scale_factor as f32);
        }
        self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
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

    fn id(&self) -> Option<Id> {
        self.content.as_widget().id()
    }

    fn set_id(&mut self, id: Id) {
        self.content.as_widget_mut().set_id(id);
    }
}

impl<'a, Message: 'a, Theme: 'a, R> From<Relieved<'a, Message, Theme, R>> for cosmic::iced::Element<'a, Message, Theme, R>
where
    R: renderer::Renderer + image::Renderer<Handle = image::Handle> + 'a,
{
    fn from(r: Relieved<'a, Message, Theme, R>) -> Self {
        cosmic::iced::Element::new(r)
    }
}

#[cfg(test)]
mod tests {
    use super::rim::{self, Corner};
    use super::*;
    use cosmic::iced::Transformation;
    use cosmic::iced::advanced::Renderer as _;

    /// What a relief draws: quads and images, in logical pixels.
    #[derive(Default)]
    struct Recorder {
        quads: Vec<(renderer::Quad, Background)>,
        images: Vec<(image::Image, Rectangle)>,
        transformations: Vec<Transformation>,
    }

    impl renderer::Renderer for Recorder {
        fn start_layer(&mut self, _bounds: Rectangle) {}
        fn end_layer(&mut self) {}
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
        fn fill_quad(&mut self, quad: renderer::Quad, background: impl Into<Background>) {
            let quad = renderer::Quad { bounds: quad.bounds * self.transformation(), ..quad };
            self.quads.push((quad, background.into()));
        }
        fn reset(&mut self, _new_bounds: Rectangle) {
            self.quads.clear();
            self.images.clear();
        }
        fn allocate_image(
            &mut self,
            _handle: &image::Handle,
            _callback: impl FnOnce(Result<image::Allocation, image::Error>) + Send + 'static,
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
            self.images.push((image, bounds * self.transformation()));
        }
    }

    /// Only the top light, in white.
    fn lit(top: Color, bottom: Color) -> Relief {
        Relief {
            fill: [Color::TRANSPARENT; 3],
            mid: 0.5,
            ring: Color::TRANSPARENT,
            top,
            bottom,
            wire: Color::TRANSPARENT,
            shadows: [Shadow::default(); 2],
        }
    }

    fn white(a: f32) -> Color {
        Color { a, ..Color::WHITE }
    }

    fn close(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn the_light_is_full_to_40_degrees_and_gone_at_70() {
        let r = 27.0;
        let (s40, s70) = (40f32.to_radians().sin(), 70f32.to_radians().sin());
        // In x from the plate's side: zero at r − r·sin70°, full at r − r·sin40°.
        assert!(close(rim::ramp(r - r * s70, r), 0.0, 1e-5));
        assert_eq!(rim::ramp(r - r * s70 - 0.5, r), 0.0);
        assert!(close(rim::ramp(r - r * s40, r), 1.0, 1e-5));
        assert_eq!(rim::ramp(r, r), 1.0);
        let mid = (r - r * s70 + r - r * s40) / 2.0;
        assert!(close(rim::ramp(mid, r), 0.5, 1e-5));
        // On the arc, that is the angle down from its top.
        for deg in [40.0f32, 55.0, 70.0] {
            let d = r - r * deg.to_radians().sin();
            let want = ((70.0 - deg) / 30.0).clamp(0.0, 1.0);
            let got = rim::ramp(d, r);
            // Linear in x, not in the angle: equal at both ends.
            if deg != 55.0 {
                assert!(close(got, want, 1e-4), "{deg}: {got}");
            }
            assert!(close(rim::sag(d, r), r - r * deg.to_radians().cos(), 1e-3));
        }
        // A square plate: full everywhere, nothing to sag.
        assert_eq!(rim::ramp(0.5, 0.0), 1.0);
        assert_eq!(rim::sag(3.0, 0.0), 0.0);
    }

    /// The sum down a column is the light's strength there: a band one
    /// physical pixel tall at the arc.
    fn column_sums(p: &rim::Piece) -> Vec<f32> {
        let c = rim::coverage(p);
        (0..p.width as usize).map(|i| (0..p.rows as usize).map(|j| c[j * p.width as usize + i]).sum()).collect()
    }

    #[test]
    fn a_disc_gets_an_arc_that_thins_and_fades() {
        // A disc of 40 at 1.5, as the Control Center's.
        let s = 1.5;
        let b = Rectangle { x: 31.0, y: 23.0, width: 40.0, height: 40.0 } * Transformation::scale(s);
        let placed = rim::place(b, 20.0 * s, true);
        let [left, right] = placed.corners.unwrap();
        assert_eq!((left.corner, right.corner), (Corner::TopLeft, Corner::TopRight));
        // The two halves meet at the top: at most a pixel of straight line.
        assert!(placed.line.is_none_or(|l| l.width <= 1.0));
        assert_eq!(right.x, left.x + left.width as i32 + placed.line.map_or(0, |l| l.width as i32));
        let r = left.radius;
        let sums = column_sums(&left);
        for (i, sum) in sums.iter().enumerate() {
            let d = i as f32 + 0.5 - (1.0 + left.fx);
            assert!(*sum <= 1.0 + 1e-4, "{i}: {sum}");
            if d > 0.5 && d < r - 0.5 {
                assert!(close(*sum, rim::ramp(d, r), 0.07), "{i}: {sum} vs {}", rim::ramp(d, r));
            }
        }
        // Lit from 70° to 70° each side, about 120° at half strength.
        let lit: f32 = sums.iter().map(|s| (s - 0.5).signum().max(0.0)).sum::<f32>() * 2.0;
        let deg = 2.0 * ((r - (r - lit / 2.0)) / r).asin().to_degrees();
        assert!((100.0..=130.0).contains(&deg), "{deg}°");
        // The band follows the arc: deeper towards the side.
        let c = rim::coverage(&left);
        let depth = |i: usize| -> f32 {
            let col: Vec<f32> = (0..left.rows as usize).map(|j| c[j * left.width as usize + i]).collect();
            let sum: f32 = col.iter().sum();
            col.iter().enumerate().map(|(j, a)| (j as f32 + 0.5) * a).sum::<f32>() / sum
        };
        let (side, top) = (8usize, left.width as usize - 1);
        let d = side as f32 + 0.5 - (1.0 + left.fx);
        assert!(close(depth(side) - depth(top), rim::sag(d, r), 0.25), "{} {}", depth(side) - depth(top), rim::sag(d, r));
        // The right half is the left one mirrored (the same fraction there).
        let rc = rim::coverage(&right);
        if right.width == left.width && right.fx == left.fx {
            for j in 0..left.rows as usize {
                for i in 0..left.width as usize {
                    assert_eq!(rc[j * right.width as usize + i], c[j * left.width as usize + left.width as usize - 1 - i]);
                }
            }
        }
    }

    #[test]
    fn a_capsule_runs_the_line_into_its_corners() {
        // A bubble 196 × 54 at 1.5.
        let s = 1.5;
        let (x, y, w, h, r) = (16.0, 17.0, 196.0, 54.0, 27.0);
        let b = Rectangle { x, y, width: w, height: h } * Transformation::scale(s);
        let placed = rim::place(b, r * s, true);
        let [left, right] = placed.corners.unwrap();
        let line = placed.line.unwrap();
        // Straight from the end of one arc to the start of the other, on the
        // top edge, one physical pixel tall.
        assert_eq!(line.x, (left.x + left.width as i32) as f32);
        assert_eq!(line.x + line.width, right.x as f32);
        assert_eq!((line.y, line.height), (y * s, 1.0));
        assert!(line.x <= (x + r) * s && line.x > (x + r) * s - 1.0);
        assert!(line.x + line.width >= (x + w - r) * s && line.x + line.width < (x + w - r) * s + 1.0);
        // Each corner from a pixel past the side, the light in it fading out.
        assert_eq!(left.x, (x * s).floor() as i32 - 1);
        assert_eq!(right.x + right.width as i32, ((x + w) * s).ceil() as i32 + 1);
        let sums = column_sums(&left);
        assert_eq!(sums[0], 0.0);
        assert!(close(*sums.last().unwrap(), 1.0, 1e-3));
        // The bottom one is the top one upside down, on the bottom edge.
        let below = rim::place(b, r * s, false);
        let [bl, _] = below.corners.unwrap();
        assert_eq!(bl.corner, Corner::BottomLeft);
        assert_eq!(below.line.unwrap().y, (y + h) * s - 1.0);
        assert_eq!(bl.y + bl.rows as i32, ((y + h) * s).ceil() as i32 + 1);
        let flipped = rim::Piece { corner: Corner::TopLeft, ..bl };
        let (up, down) = (rim::coverage(&flipped), rim::coverage(&bl));
        let (w_, h_) = (bl.width as usize, bl.rows as usize);
        for j in 0..h_ {
            for i in 0..w_ {
                assert_eq!(down[j * w_ + i], up[(h_ - 1 - j) * w_ + i]);
            }
        }
    }

    #[test]
    fn one_physical_pixel_at_every_scale() {
        rim::forget();
        let b = Rectangle { x: 16.0, y: 17.0, width: 196.0, height: 54.0 };
        for s in [1.0f32, 1.5, 2.0] {
            let mut r = Recorder::default();
            draw(&mut r, b, 27.0, &lit(white(0.85), white(0.22)), s);
            let px = 1.0 / s;
            // Top and bottom: a line each, one physical pixel tall, at the
            // edge; the bottom's one pixel up from it.
            let lines: Vec<Rectangle> = r.quads.iter().map(|(q, _)| q.bounds).filter(|q| q.height < 1.01).collect();
            assert_eq!(lines.len(), 2, "{s}");
            assert!(close(lines[0].height, px, 1e-5) && close(lines[0].y, b.y, 1e-5), "{s}: {:?}", lines[0]);
            assert!(close(lines[1].height, px, 1e-5) && close(lines[1].y, b.y + b.height - px, 1e-5), "{s}");
            // Four corners on whole physical pixels, at the colour's alpha.
            assert_eq!(r.images.len(), 4);
            for (img, bounds) in &r.images {
                for v in [bounds.x, bounds.y, bounds.width, bounds.height] {
                    assert!(close(v * s, (v * s).round(), 1e-3), "{s}: {bounds:?}");
                }
                assert!(img.snap);
            }
            assert!(close(r.images[0].0.opacity, 0.85, 1e-6) && close(r.images[2].0.opacity, 0.22, 1e-6));
        }
        // Moved and drawn larger (a popup's pop-in): still on the window's grid.
        let mut r = Recorder::default();
        let t = Transformation::translate(0.3, 0.0) * Transformation::scale(1.1);
        r.with_transformation(t, |r| draw(r, b, 27.0, &lit(white(0.85), Color::TRANSPARENT), 1.5));
        assert_eq!(r.images.len(), 2);
        for (_, bounds) in &r.images {
            assert!(close(bounds.x * 1.5, (bounds.x * 1.5).round(), 1e-3), "{bounds:?}");
        }
    }

    #[test]
    fn nothing_without_a_colour_and_nothing_new_when_nothing_changes() {
        rim::forget();
        let b = Rectangle { x: 10.0, y: 10.0, width: 40.0, height: 40.0 };
        let mut r = Recorder::default();
        draw(&mut r, b, 20.0, &lit(Color::TRANSPARENT, Color::TRANSPARENT), 1.5);
        assert!(r.images.is_empty() && r.quads.len() == 1, "the plate alone");
        draw(&mut r, b, 20.0, &lit(white(0.70), Color { a: 0.07, ..Color::BLACK }), 1.5);
        let (n, bytes) = rim::cached();
        assert_eq!(n, 4);
        assert!(bytes > 0);
        // Drawn again, or in the other tone's alpha: the same images.
        let first = r.images[0].0.handle.id();
        r.images.clear();
        draw(&mut r, b, 20.0, &lit(white(0.24), Color { a: 0.18, ..Color::BLACK }), 1.5);
        assert_eq!(rim::cached(), (n, bytes));
        assert_eq!(r.images[0].0.handle.id(), first);
        // Never more than the cap.
        for i in 0..400 {
            let b = Rectangle { x: 10.0, y: 10.0, width: 40.0 + i as f32, height: 40.0 };
            draw(&mut r, b, 20.0 + (i % 40) as f32 * 0.25, &lit(white(0.5), Color::TRANSPARENT), 1.5);
        }
        assert!(rim::cached().0 <= 128);
    }

    /// Option (b), measured against what is drawn: a quad a physical pixel
    /// wide down each corner's arc where it is lit (and one for the
    /// straight part), or as few as keep each within a quarter pixel of it.
    fn strips<R: renderer::Renderer>(renderer: &mut R, b: Rectangle, radius: f32, scale: f32, color: Color, top: bool) -> usize {
        let (r, px) = (radius * scale, 1.0 / scale);
        let mut n = 0;
        let first = r * (1.0 - 70f32.to_radians().sin());
        let cols = (r - first).ceil() as usize;
        for side in [0.0, 1.0] {
            for i in 0..cols {
                let d = first + i as f32 + 0.5;
                let x = if side == 0.0 { b.x + d / scale } else { b.x + b.width - d / scale };
                let sag = rim::sag(d, r) / scale;
                let y = if top { b.y + sag } else { b.y + b.height - sag - px };
                renderer.fill_quad(
                    renderer::Quad { bounds: Rectangle { x, y, width: px, height: px }, ..renderer::Quad::default() },
                    Background::Color(Color { a: color.a * rim::ramp(d, r), ..color }),
                );
                n += 1;
            }
        }
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle { x: b.x + radius, y: b.y, width: b.width - 2.0 * radius, height: px },
                ..renderer::Quad::default()
            },
            Background::Color(color),
        );
        n + 1
    }

    fn merged(radius: f32, scale: f32) -> usize {
        let r = radius * scale;
        let first = r * (1.0 - 70f32.to_radians().sin());
        let cols = (r - first).ceil() as usize;
        let (mut n, mut from) = (0, None::<f32>);
        for i in 0..cols {
            let y = rim::sag(first + i as f32 + 0.5, r);
            match from {
                Some(y0) if (y - y0).abs() <= 0.25 => {}
                _ => {
                    n += 1;
                    from = Some(y);
                }
            }
        }
        2 * n + 1
    }

    /// A Control Center: 12 discs of 40, 10 bubbles 54 tall, the player and
    /// its cover, 4 sliders (track and fill, 12 tall). Each with its light
    /// and its bottom.
    fn control_center() -> Vec<(Rectangle, f32)> {
        let mut v = Vec::new();
        for i in 0..10 {
            let w = if i < 6 { 196.0 } else { 96.0 };
            v.push((Rectangle { x: 16.0 + (i % 2) as f32 * 212.0, y: 16.0 + (i / 2) as f32 * 70.0, width: w, height: 54.0 }, 27.0));
        }
        for i in 0..12 {
            v.push((Rectangle { x: 23.0 + (i % 2) as f32 * 212.0, y: 23.0 + (i / 2) as f32 * 70.0, width: 40.0, height: 40.0 }, 20.0));
        }
        v.push((Rectangle { x: 16.0, y: 380.0, width: 408.0, height: 64.0 }, 24.0));
        v.push((Rectangle { x: 28.0, y: 392.0, width: 40.0, height: 40.0 }, 10.0));
        for i in 0..4 {
            let y = 470.0 + i as f32 * 44.0;
            v.push((Rectangle { x: 50.0, y, width: 320.0, height: 12.0 }, 6.0));
            v.push((Rectangle { x: 50.0, y, width: 60.0 + 60.0 * i as f32, height: 12.0 }, 6.0));
        }
        v
    }

    #[test]
    fn a_control_center_costs_few_primitives() {
        let relief = lit(white(0.85), white(0.22));
        let cc = control_center();
        for s in [1.0f32, 1.5, 2.0] {
            rim::forget();
            let mut r = Recorder::default();
            let cold = std::time::Instant::now();
            for (b, radius) in &cc {
                draw(&mut r, *b, *radius, &relief, s);
            }
            let cold = cold.elapsed();
            let (plates, a_quads, a_images) = (cc.len(), r.quads.len() - cc.len(), r.images.len());
            let (pieces, bytes) = rim::cached();
            const N: u32 = 200;
            let warm = std::time::Instant::now();
            for _ in 0..N {
                r.quads.clear();
                r.images.clear();
                for (b, radius) in &cc {
                    draw(&mut r, *b, *radius, &relief, s);
                }
            }
            let warm = warm.elapsed() / N;
            assert_eq!(rim::cached(), (pieces, bytes), "nothing new once drawn");
            let mut q = Recorder::default();
            let b_time = std::time::Instant::now();
            let mut b_quads = 0;
            for _ in 0..N {
                q.quads.clear();
                b_quads = 0;
                for (b, radius) in &cc {
                    b_quads += strips(&mut q, *b, *radius, s, relief.top, true);
                    b_quads += strips(&mut q, *b, *radius, s, relief.bottom, false);
                }
            }
            let b_time = b_time.elapsed() / N;
            let b_merged: usize = cc.iter().map(|(_, radius)| 2 * merged(*radius, s)).sum();
            println!(
                "rim @{s}: {plates} plates; (a) {a_quads} line quads + {a_images} images = {} primitives, \
                 {pieces} corner images cached = {bytes} B ({:.1} KiB), cold {cold:?}, warm {warm:?} per frame; \
                 (b) {b_quads} quads a pixel wide ({b_merged} merged to 1/4 px), {b_time:?} per frame",
                a_quads + a_images,
                bytes as f32 / 1024.0,
            );
            // Two corners and at most one line per edge.
            assert!(a_images <= 4 * plates && a_quads <= 2 * plates);
            assert!(a_quads + a_images < b_merged);
        }
    }
}
