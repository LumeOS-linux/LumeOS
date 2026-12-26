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
//! On the popups' material a plate's outer edge can instead be the light of
//! lume-comp's lens on a widget ([`Lens`]): a Fresnel glow in a bezel three
//! quarters of the corner radius deep, lit from the top left (or, sunken,
//! from the bottom right with a shade at the top left). It takes the place of
//! the ring and the wire; the crescents stay. The topbar's popups opt into
//! their own edges ([`Edge`]): a line one physical pixel wide on their
//! plates, and a softer glow on their card's outline ([`draw_lens`]).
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
    /// The lens's edge light instead of `ring` and `wire` (see [`Lens`]).
    pub lens: Option<Lens>,
}

/// The light along the edge of lume-comp's lens on a widget
/// (`glass_shape.frag`'s rim), drawn by the client: Fresnel in a bezel of
/// three quarters of the corner radius (two logical pixels the least), lit
/// from −45°. A sunken one (a well: a segmented control's track, a text
/// field) takes its light from 135° on the side facing it and a shade on the
/// other. White, as strong as the light tone or the dark one has it: both
/// are rasterized once and a tone turning ([`crate::palette::TONE_TURN`])
/// only fades one into the other. How it is drawn is its [`Edge`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lens {
    pub sunken: bool,
    /// 0 light, 1 dark; between while a popup turns.
    pub tone: f32,
    pub edge: Edge,
}

/// How a [`Lens`]'s light is drawn. The widget's unless a surface opts into
/// another (the topbar's popups, `PopupGlass::topbar`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Edge {
    /// lume-comp's lens on a widget, as the module has it.
    #[default]
    Widget,
    /// The same with its brightness and its bezel times 0.78: the card of a
    /// topbar popup (approved 21/12, `aro_ext`): k 1.872 light, 0.624 dark,
    /// a bezel of 0.585 of the radius. Raised only.
    Soft,
    /// A line one physical pixel wide just inside the edge (approved 21/12,
    /// `aro_fino`), white, lit from −45° with no bezel: full facing the
    /// light, 0.25 + 0.75 · 0.6 of it on the far side, at 0.40 in the light
    /// tone and 0.29 in the dark one. Sunken, its light from 135° on the
    /// bottom and the right (0.25 light, 0.145 dark) and a black shade on the
    /// top and the left (0.10 light, 0.25 dark), gone where the edge runs
    /// along the light. Rasterized once at full strength: the tone, turning
    /// or not, is only the images' opacity. The plates of a topbar popup.
    Line,
}

impl Lens {
    pub const fn raised(tone: f32) -> Lens {
        Lens { sunken: false, tone, edge: Edge::Widget }
    }

    pub const fn sunken(tone: f32) -> Lens {
        Lens { sunken: true, tone, edge: Edge::Widget }
    }

    /// The same lens drawn as `edge`.
    #[must_use]
    pub const fn with_edge(self, edge: Edge) -> Lens {
        Lens { edge, ..self }
    }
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

/// The edges of the popups' material, drawn as images rasterized once and
/// placed on the window's physical pixels (as [`rim`]'s corners, a quarter
/// pixel the finest), nine-slice: the four corners, each lit its own way,
/// and the four sides, whose light across them is the same all along: one
/// texel along the side, stretched. Per physical pixel, how far in from the
/// edge of the rounded rectangle its centre is and which way the edge there
/// faces. Two kinds of looks ([`Look`]):
///
/// - the light of lume-comp's lens on a widget (`glass_shape.frag`'s rim,
///   the approved preview's `aro`): Fresnel in a bezel, lit from −45°, or
///   its softer card's ([`super::Edge::Soft`], `aro_ext`);
/// - a line one physical pixel wide just inside the edge, lit the same way
///   ([`super::Edge::Line`], `aro_fino`).
mod lens {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use cosmic::iced::Rectangle;
    use cosmic::iced::advanced::image;
    use cosmic::iced::advanced::renderer;

    use super::rim::Corner;
    use super::{Edge, Lens};

    /// `glass_shape.frag`'s rim: its specular strength and its bezel's slope.
    const SPEC: f64 = 0.9;
    const DEPTH: f64 = 2.0;

    /// [`Edge::Soft`] against the widget's lens: its brightness and its
    /// bezel (approved 21/12, `aro_ext`'s `EXT_K` and `EXT_BEZEL`).
    const SOFT: f64 = 0.78;

    /// The line's strength in the light tone and in the dark one: raised,
    /// and sunken its light and its shade (approved 21/12, `aro_fino`'s
    /// `FINO_A`, `FUNDO_LUZ` and `FUNDO_SOMBRA`; the dark tone's raised line
    /// and sunken light raised from 0.20 and 0.10 after Gabriel saw it).
    pub(super) const RAISED: [f32; 2] = [0.40, 0.29];
    pub(super) const SUNKEN_LIGHT: [f32; 2] = [0.25, 0.145];
    pub(super) const SUNKEN_SHADE: [f32; 2] = [0.10, 0.25];

    /// The bezel of a lens with corners of `radius`: three quarters of it,
    /// times [`SOFT`] when `soft`; two logical pixels the least.
    pub(super) fn bezel(radius: f32, soft: bool) -> f32 {
        (0.75 * if soft { SOFT as f32 } else { 1.0 } * radius).max(2.0)
    }

    /// How far the line's light reaches in: one physical pixel.
    const LINE: f32 = 1.0;

    /// How much of the light from `light` (degrees, y down: −45° the top
    /// left) an edge whose outward normal is `n` faces.
    fn facing(n: (f64, f64), light: f64) -> f64 {
        let a = light.to_radians();
        n.0 * a.sin() - n.1 * a.cos()
    }

    /// The raised light's spread: full facing the light, 0.25 + 0.75 · 0.6
    /// away from it.
    fn lit(facing: f64) -> f64 {
        0.25 + 0.75 * (facing.max(0.0) + 0.6 * (-facing).max(0.0))
    }

    /// What a piece is rasterized as.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub(super) enum Look {
        /// lume-comp's lens on a widget, as strong as the dark tone
        /// (`dark`) or the light one has it (the two are faded one into the
        /// other); `soft`, [`Edge::Soft`]'s.
        Widget { sunken: bool, dark: bool, soft: bool },
        /// The line raised, white at full strength: its tone is the
        /// image's opacity ([`RAISED`]).
        Raised,
        /// The line sunken, its light (white, the bottom and the right) or
        /// its shade (black, the top and the left), at full strength: each
        /// faded by its own opacity.
        Light,
        Shade,
    }

    /// One pixel of the widget's lens, straight RGBA: its centre `inside`
    /// physical pixels in from the edge of a lens of `bezel`, where the
    /// edge's outward normal is `n`; `dark`, as strong as the dark tone has
    /// it; `soft`, its `k` times [`SOFT`].
    pub(super) fn texel(inside: f64, bezel: f64, n: (f64, f64), sunken: bool, dark: bool, soft: bool) -> [u8; 4] {
        let cover = (inside + 0.5).clamp(0.0, 1.0);
        let x = inside.max(0.0) / bezel;
        if cover <= 0.0 || x >= 1.0 {
            return [255, 255, 255, 0];
        }
        let s = (1.0 - x).clamp(0.0, 1.0);
        let s3 = s * s * s;
        let rest = (1.0 - s3 * s).max(1e-6);
        let height = rest.sqrt().sqrt();
        let steep = (DEPTH * s3 * height / rest).atan();
        let t = (1.0 - steep.cos()).max(0.0);
        let t5 = t.powi(5);
        let k = if dark { 0.8 } else { 2.4 } * if soft { SOFT } else { 1.0 };
        let (a, white) = if sunken {
            let f = facing(n, 135.0);
            let lit = (SPEC * t5 * f.max(0.0) * k * 0.55).clamp(0.0, 1.0) * cover;
            let shade = (SPEC * t5 * (-f).max(0.0) * if dark { 0.55 } else { 0.30 }).clamp(0.0, 1.0) * cover;
            let a = lit + shade * (1.0 - lit);
            (a, if a > 0.0 { lit / a } else { 1.0 })
        } else {
            ((SPEC * t5 * lit(facing(n, -45.0)) * k).clamp(0.0, 1.0) * cover, 1.0)
        };
        let q = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let w = q(white);
        [w, w, w, q(a)]
    }

    /// One pixel of the line, straight RGBA at full strength: its centre
    /// `inside` physical pixels in from the edge, where the edge's outward
    /// normal is `n`. The line is the plate's cover less itself one pixel
    /// in. Raised, lit from −45°; sunken, the light from 135° on the side
    /// facing it and the shade on the other, full on a straight side and
    /// gone where the edge runs along the light.
    pub(super) fn line_texel(inside: f64, n: (f64, f64), look: Look) -> [u8; 4] {
        let ring = (inside + 0.5).clamp(0.0, 1.0) - (inside - 0.5).clamp(0.0, 1.0);
        let sunken = |f: f64| (f.abs() / 0.5f64.sqrt()).clamp(0.0, 1.0);
        let (a, white) = match look {
            Look::Raised => (lit(facing(n, -45.0)), 255),
            Look::Light => {
                let f = facing(n, 135.0);
                (if f > 0.0 { sunken(f) } else { 0.0 }, 255)
            }
            Look::Shade => {
                let f = facing(n, 135.0);
                (if f < 0.0 { sunken(f) } else { 0.0 }, 0)
            }
            Look::Widget { .. } => (0.0, 255),
        };
        [white, white, white, ((a * ring).clamp(0.0, 1.0) * 255.0).round() as u8]
    }

    /// A rounded rectangle's corner, `px` and `py` in from its two sides
    /// (the pixel's centre), with corners of `radius`: how far in from the
    /// edge it is and the edge's outward normal there, for the top-left one.
    pub(super) fn in_corner(px: f64, py: f64, radius: f64) -> (f64, (f64, f64)) {
        let (qx, qy) = (radius - px, radius - py);
        let (mx, my) = (qx.max(0.0), qy.max(0.0));
        let l = mx.hypot(my);
        let inside = -(l + qx.max(qy).min(0.0) - radius);
        let n = if qx > 0.0 && qy > 0.0 {
            let l = l.max(1e-9);
            (-mx / l, -my / l)
        } else if qx >= qy {
            (-1.0, 0.0)
        } else {
            (0.0, -1.0)
        };
        (inside, n)
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub(super) enum Side {
        Top,
        Bottom,
        Left,
        Right,
    }

    /// What a piece holds.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(super) enum Part {
        /// A corner as the top-left one, flipped for the others: the plate's
        /// sides `fx` and `fy` into its first column and row, an arc of
        /// `radius`.
        Corner { corner: Corner, radius: f32, fx: f32, fy: f32 },
        /// A side: the light across it, the edge `f` into its first texel
        /// (its last, for the bottom and the right), one texel along it.
        Side { side: Side, f: f32 },
    }

    /// One piece of an edge, in physical pixels: an image of `texels` drawn
    /// at `at` (a corner one texel a pixel; a side stretched along it).
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(super) struct Piece {
        pub part: Part,
        pub bezel: f32,
        pub texels: (u32, u32),
        pub at: Rectangle,
    }

    /// To the quarter physical pixel.
    fn quarter(v: f32) -> f32 {
        (v * 4.0).round() / 4.0
    }

    /// The pieces of the edge around the plate at `b` with corners of
    /// `radius` whose light reaches `bezel` in, all in physical pixels: up
    /// to four corners and four sides.
    ///
    /// A corner is the square of the radius or of the bezel, the larger:
    /// past it along a side the light depends on the distance to that side
    /// alone. A plate too small for that (smaller than twice its bezel) has
    /// its corners meet in the middle, each lit as if alone.
    pub(super) fn place(b: Rectangle, radius: f32, bezel: f32) -> Vec<Piece> {
        let (x0, x1) = (quarter(b.x), quarter(b.x + b.width));
        let (y0, y1) = (quarter(b.y), quarter(b.y + b.height));
        let half = ((x1 - x0).min(y1 - y0) / 2.0).max(0.0);
        if half <= 0.0 {
            return Vec::new();
        }
        let radius = quarter(radius.clamp(0.0, half)).min(half);
        let bezel = quarter(bezel).max(0.25);
        let c = radius.max(bezel).min(half);
        // Columns: the left corner from the pixel the side is in, the right
        // one mirrored, never past where the left one ends.
        let fx_l = x0 - x0.floor();
        let left = x0.floor() as i32;
        let width_l = (fx_l + c).ceil() as i32;
        let seam_l = left + width_l;
        let fx_r = x1.ceil() - x1;
        let right = x1.ceil() as i32;
        let width_r = ((fx_r + c).ceil() as i32).min(right - seam_l).max(0);
        let seam_r = right - width_r;
        let fy_t = y0 - y0.floor();
        let top = y0.floor() as i32;
        let rows_t = (fy_t + c).ceil() as i32;
        let seam_t = top + rows_t;
        let fy_b = y1.ceil() - y1;
        let bottom = y1.ceil() as i32;
        let rows_b = ((fy_b + c).ceil() as i32).min(bottom - seam_t).max(0);
        let seam_b = bottom - rows_b;
        let rect = |x: i32, y: i32, w: i32, h: i32| Rectangle { x: x as f32, y: y as f32, width: w as f32, height: h as f32 };
        let mut v = Vec::with_capacity(8);
        let mut corner = |corner, fx, fy, x, y, w: i32, h: i32| {
            if w > 0 && h > 0 {
                v.push(Piece {
                    part: Part::Corner { corner, radius, fx, fy },
                    bezel,
                    texels: (w as u32, h as u32),
                    at: rect(x, y, w, h),
                });
            }
        };
        corner(Corner::TopLeft, fx_l, fy_t, left, top, width_l, rows_t);
        corner(Corner::TopRight, fx_r, fy_t, seam_r, top, width_r, rows_t);
        corner(Corner::BottomLeft, fx_l, fy_b, left, seam_b, width_l, rows_b);
        corner(Corner::BottomRight, fx_r, fy_b, seam_r, seam_b, width_r, rows_b);
        // Each side as deep as its light, and no deeper than its corners.
        let deep = |f: f32, most: i32| ((f + bezel).ceil() as i32).min(most);
        let mut side = |side, f, x, y, w: i32, h: i32, texels: (i32, i32)| {
            if w > 0 && h > 0 {
                v.push(Piece {
                    part: Part::Side { side, f },
                    bezel,
                    texels: (texels.0 as u32, texels.1 as u32),
                    at: rect(x, y, w, h),
                });
            }
        };
        let (along, d_t, d_b) = (seam_r - seam_l, deep(fy_t, rows_t), deep(fy_b, rows_b));
        side(Side::Top, fy_t, seam_l, top, along, d_t, (1, d_t));
        side(Side::Bottom, fy_b, seam_l, bottom - d_b, along, d_b, (1, d_b));
        let (along, d_l, d_r) = (seam_b - seam_t, deep(fx_l, width_l), deep(fx_r, width_r));
        side(Side::Left, fx_l, left, seam_t, d_l, along, (d_l, 1));
        side(Side::Right, fx_r, right - d_r, seam_t, d_r, along, (d_r, 1));
        v
    }

    /// The texels of `p` in `look`, straight RGBA, row by row.
    pub(super) fn raster(p: &Piece, look: Look) -> Vec<u8> {
        let (w, h) = (p.texels.0 as usize, p.texels.1 as usize);
        let bezel = f64::from(p.bezel);
        let mut out = Vec::with_capacity(w * h * 4);
        for j in 0..h {
            for i in 0..w {
                let (inside, n) = match p.part {
                    Part::Corner { corner, radius, fx, fy } => {
                        let flip_x = matches!(corner, Corner::TopRight | Corner::BottomRight);
                        let flip_y = matches!(corner, Corner::BottomLeft | Corner::BottomRight);
                        let ti = if flip_x { w - 1 - i } else { i };
                        let tj = if flip_y { h - 1 - j } else { j };
                        let px = ti as f64 + 0.5 - f64::from(fx);
                        let py = tj as f64 + 0.5 - f64::from(fy);
                        let (inside, (nx, ny)) = in_corner(px, py, f64::from(radius));
                        (inside, (if flip_x { -nx } else { nx }, if flip_y { -ny } else { ny }))
                    }
                    Part::Side { side, f } => {
                        let f = f64::from(f);
                        match side {
                            Side::Top => (j as f64 + 0.5 - f, (0.0, -1.0)),
                            Side::Bottom => ((h - 1 - j) as f64 + 0.5 - f, (0.0, 1.0)),
                            Side::Left => (i as f64 + 0.5 - f, (-1.0, 0.0)),
                            Side::Right => ((w - 1 - i) as f64 + 0.5 - f, (1.0, 0.0)),
                        }
                    }
                };
                out.extend_from_slice(&match look {
                    Look::Widget { sunken, dark, soft } => texel(inside, bezel, n, sunken, dark, soft),
                    _ => line_texel(inside, n, look),
                });
            }
        }
        out
    }

    /// What tells two rasterized pieces apart (its lengths, as [`place`]
    /// puts them on quarter pixels): the tone's fade is the image's opacity,
    /// so it needs none new.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    struct Key {
        part: u8,
        lengths: [u32; 4],
        texels: (u32, u32),
        look: Look,
    }

    fn key(p: &Piece, look: Look) -> Key {
        let (part, lengths) = match p.part {
            Part::Corner { corner, radius, fx, fy } => (corner as u8, [radius, p.bezel, fx, fy]),
            Part::Side { side, f } => (4 + side as u8, [0.0, p.bezel, f, 0.0]),
        };
        Key { part, lengths: lengths.map(f32::to_bits), texels: p.texels, look }
    }

    /// The pieces rasterized: at most [`CAP`], the least recently drawn
    /// going first (as [`super::rim`]'s corners). A piece with no light in
    /// it (a sunken line's light on its top) is kept as none.
    struct Cache {
        map: HashMap<Key, (Option<image::Handle>, u64, usize)>,
        tick: u64,
        bytes: usize,
        made: u64,
    }

    const CAP: usize = 256;

    thread_local! {
        static CACHE: RefCell<Cache> = RefCell::new(Cache { map: HashMap::new(), tick: 0, bytes: 0, made: 0 });
    }

    fn image_of(p: &Piece, look: Look) -> Option<image::Handle> {
        let key = key(p, look);
        CACHE.with_borrow_mut(|c| {
            c.tick += 1;
            let tick = c.tick;
            if let Some((handle, used, _)) = c.map.get_mut(&key) {
                *used = tick;
                return handle.clone();
            }
            if c.map.len() >= CAP
                && let Some(oldest) = c.map.iter().min_by_key(|(_, (_, used, _))| *used).map(|(k, _)| *k)
                && let Some((_, _, bytes)) = c.map.remove(&oldest)
            {
                c.bytes -= bytes;
            }
            let pixels = raster(p, look);
            c.made += 1;
            let lit = pixels.iter().skip(3).step_by(4).any(|a| *a > 0);
            let bytes = if lit { pixels.len() } else { 0 };
            c.bytes += bytes;
            log::trace!(
                "relief: an edge piece of {} × {} rasterized; {} kept, {} bytes",
                p.texels.0,
                p.texels.1,
                c.map.len() + 1,
                c.bytes
            );
            let handle = lit.then(|| image::Handle::from_rgba(p.texels.0, p.texels.1, pixels));
            c.map.insert(key, (handle.clone(), tick, bytes));
            handle
        })
    }

    /// How many pieces are kept and how many were ever made.
    pub(super) fn made() -> (usize, u64) {
        CACHE.with_borrow(|c| (c.map.len(), c.made))
    }

    /// How many pieces are kept, their bytes, and how many were ever made.
    #[cfg(test)]
    pub(super) fn cached() -> (usize, usize, u64) {
        CACHE.with_borrow(|c| (c.map.len(), c.bytes, c.made))
    }

    #[cfg(test)]
    pub(super) fn forget() {
        CACHE.with_borrow_mut(|c| {
            c.map.clear();
            c.bytes = 0;
        });
    }

    /// Draws `pieces` in `look` at `opacity`, from physical pixels at `s`.
    fn draw_pieces<R>(renderer: &mut R, pieces: &[Piece], s: f32, look: Look, opacity: f32)
    where
        R: renderer::Renderer + image::Renderer<Handle = image::Handle>,
    {
        if opacity <= 0.0 {
            return;
        }
        let logical = |r: Rectangle| Rectangle { x: r.x / s, y: r.y / s, width: r.width / s, height: r.height / s };
        for p in pieces {
            if let Some(handle) = image_of(p, look) {
                let bounds = logical(p.at);
                let picture =
                    image::Image::new(handle).filter_method(image::FilterMethod::Nearest).opacity(opacity).snap(true);
                renderer.draw_image(picture, bounds, bounds);
            }
        }
    }

    fn valid(scale: f32) -> f32 {
        if scale.is_finite() && scale > 0.0 { scale } else { 1.0 }
    }

    fn tone(tone: f32) -> f32 {
        if tone.is_finite() { tone.clamp(0.0, 1.0) } else { 0.0 }
    }

    /// Draws `lens` as the widget's lens (or [`Edge::Soft`]'s) around the
    /// plate at `b` (the window's logical pixels) with corners of `radius`
    /// and a bezel of `bezel`, at `scale`: the light tone's pieces at
    /// 1 − tone, the dark one's at tone.
    pub(super) fn draw<R>(
        renderer: &mut R,
        b: Rectangle,
        radius: f32,
        bezel: f32,
        scale: f32,
        lens: Lens,
        within: Option<Rectangle>,
    ) where
        R: renderer::Renderer + image::Renderer<Handle = image::Handle>,
    {
        if !(b.width > 0.0 && b.height > 0.0) {
            return;
        }
        let s = valid(scale);
        let mut pieces = place(b * cosmic::iced::Transformation::scale(s), radius * s, bezel * s);
        if let Some(within) = within {
            let within = within * cosmic::iced::Transformation::scale(s);
            pieces.retain(|p| p.at.intersects(&within));
        }
        let t = tone(lens.tone);
        let (sunken, soft) = (lens.sunken, lens.edge == Edge::Soft);
        draw_pieces(renderer, &pieces, s, Look::Widget { sunken, dark: false, soft }, 1.0 - t);
        draw_pieces(renderer, &pieces, s, Look::Widget { sunken, dark: true, soft }, t);
    }

    /// The strength of `of` (light, dark) at `tone`.
    pub(super) fn at(of: [f32; 2], t: f32) -> f32 {
        of[0] + (of[1] - of[0]) * tone(t)
    }

    /// Draws the line of `lens` inside the edge of the plate at `b` (the
    /// window's logical pixels) with corners of `radius`, at `scale`: the
    /// same images at every tone, the tone their opacity.
    pub(super) fn draw_line<R>(renderer: &mut R, b: Rectangle, radius: f32, scale: f32, lens: Lens)
    where
        R: renderer::Renderer + image::Renderer<Handle = image::Handle>,
    {
        if !(b.width > 0.0 && b.height > 0.0) {
            return;
        }
        let s = valid(scale);
        let pieces = place(b * cosmic::iced::Transformation::scale(s), radius * s, LINE);
        if lens.sunken {
            draw_pieces(renderer, &pieces, s, Look::Light, at(SUNKEN_LIGHT, lens.tone));
            draw_pieces(renderer, &pieces, s, Look::Shade, at(SUNKEN_SHADE, lens.tone));
        } else {
            draw_pieces(renderer, &pieces, s, Look::Raised, at(RAISED, lens.tone));
        }
    }

    /// The pieces of the line around the plate at `b` (physical pixels).
    #[cfg(test)]
    pub(super) fn place_line(b: Rectangle, radius: f32) -> Vec<Piece> {
        place(b, radius, LINE)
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
    // The lens's line takes the place of the ring and the wire.
    let ring = if relief.lens.is_none() { relief.ring } else { Color::TRANSPARENT };
    if relief.wire.a > 0.0 && relief.lens.is_none() {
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
                width: if ring.a > 0.0 { px } else { 0.0 },
                color: ring,
            },
            shadow: Shadow::default(),
            snap: false,
        },
        relief.background(),
    );
    if relief.top.a <= 0.0 && relief.bottom.a <= 0.0 && relief.lens.is_none() {
        return;
    }
    // On the window's pixels, wherever the plate is drawn (moved, or larger
    // or smaller than laid out).
    let transformation = renderer.transformation();
    let zoom = transformation.scale_factor();
    let (window, r) = (bounds * transformation, radius * zoom);
    in_window(renderer, transformation, |renderer| {
        rim::draw(renderer, window, r, scale, relief.top, true);
        rim::draw(renderer, window, r, scale, relief.bottom, false);
        if let Some(l) = relief.lens {
            draw_edge(renderer, window, radius, zoom, scale, l, None);
        }
    });
}

/// Draws `lens` around `window` (the plate in the window's logical pixels,
/// laid out with corners of `radius` and drawn `zoom` times larger), at
/// `scale`, as its [`Edge`] has it; of a lens's light, only the pieces that
/// meet `within` (the window's logical pixels) when there is one.
fn draw_edge<R>(renderer: &mut R, window: Rectangle, radius: f32, zoom: f32, scale: f32, l: Lens, within: Option<Rectangle>)
where
    R: renderer::Renderer + image::Renderer<Handle = image::Handle>,
{
    let r = radius * zoom;
    match l.edge {
        Edge::Line => lens::draw_line(renderer, window, r, scale, l),
        Edge::Widget | Edge::Soft => {
            lens::draw(renderer, window, r, lens::bezel(radius, l.edge == Edge::Soft) * zoom, scale, l, within)
        }
    }
}

/// How many pieces of the light of lenses ([`Edge::Widget`], [`Edge::Soft`])
/// this thread keeps rasterized, and how many it ever made: for a test that
/// what moves does not rasterize its edge anew on every frame.
pub fn lens_pieces() -> (usize, u64) {
    lens::made()
}

/// Draws the light of `lens` alone along the inside of the edge of the
/// rounded rectangle at `bounds` with corners of `radius`, at `scale`: a
/// card's outline on the popups' material ([`crate::frame::Framed::lens`]).
pub fn draw_lens<R>(renderer: &mut R, bounds: Rectangle, radius: f32, lens: Lens, scale: f32)
where
    R: renderer::Renderer + image::Renderer<Handle = image::Handle>,
{
    if !(bounds.width > 0.0 && bounds.height > 0.0) {
        return;
    }
    let radius = radius.clamp(0.0, bounds.width.min(bounds.height) / 2.0);
    let transformation = renderer.transformation();
    let zoom = transformation.scale_factor();
    let window = bounds * transformation;
    in_window(renderer, transformation, |renderer| draw_edge(renderer, window, radius, zoom, scale, lens, None));
}

/// [`draw_lens`], only the pieces of its light that meet `within`: those
/// cut off by the clip around it (a notch's top corners, above the screen)
/// are neither rasterized nor drawn.
pub fn draw_lens_within<R>(renderer: &mut R, bounds: Rectangle, radius: f32, lens: Lens, scale: f32, within: Rectangle)
where
    R: renderer::Renderer + image::Renderer<Handle = image::Handle>,
{
    if !(bounds.width > 0.0 && bounds.height > 0.0) {
        return;
    }
    let radius = radius.clamp(0.0, bounds.width.min(bounds.height) / 2.0);
    let transformation = renderer.transformation();
    let zoom = transformation.scale_factor();
    let (window, within) = (bounds * transformation, within * transformation);
    in_window(renderer, transformation, |renderer| draw_edge(renderer, window, radius, zoom, scale, lens, Some(within)));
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
    use super::lens;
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
            lens: None,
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
        for s in [1.0f32, 1.5, 1.6, 2.0] {
            let mut r = Recorder::default();
            draw(&mut r, b, 27.0, &lit(white(0.85), white(0.22)), s);
            let px = 1.0 / s;
            // Top and bottom: a line each, one physical pixel tall, at the
            // edge (to the quarter physical pixel); the bottom's one pixel up
            // from it.
            let quarter = |v: f32| (v * s * 4.0).round() / 4.0 / s;
            let lines: Vec<Rectangle> = r.quads.iter().map(|(q, _)| q.bounds).filter(|q| q.height < 1.01).collect();
            assert_eq!(lines.len(), 2, "{s}");
            assert!(close(lines[0].height, px, 1e-5) && close(lines[0].y, quarter(b.y), 1e-5), "{s}: {:?}", lines[0]);
            assert!(close(lines[1].height, px, 1e-5) && close(lines[1].y, quarter(b.y + b.height) - px, 1e-5), "{s}");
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
        for s in [1.0f32, 1.5, 1.6, 2.0] {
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

    // ---- the lens: the widget's, the topbar card's softer one, the plates' line ----

    use lens::Look;

    /// The pieces of an edge, as the renderer puts them on the window's
    /// physical pixels: each pixel's straight RGBA, and how many pieces
    /// covered it. `at` the plate in physical pixels.
    fn assembled(at: Rectangle, radius: f32, bezel: f32, look: Look) -> (usize, usize, Vec<[u8; 4]>, Vec<u8>) {
        let pieces = lens::place(at, radius, bezel);
        let (w, h) = ((at.x + at.width).ceil() as usize + 1, (at.y + at.height).ceil() as usize + 1);
        let mut img = vec![[255u8, 255, 255, 0]; w * h];
        let mut hits = vec![0u8; w * h];
        for p in &pieces {
            let texels = lens::raster(p, look);
            let (tw, th) = (p.texels.0 as usize, p.texels.1 as usize);
            for y in 0..p.at.height as usize {
                for x in 0..p.at.width as usize {
                    // Nearest: the texel under the pixel's centre.
                    let ti = ((x as f32 + 0.5) * tw as f32 / p.at.width) as usize;
                    let tj = ((y as f32 + 0.5) * th as f32 / p.at.height) as usize;
                    let (px, py) = (p.at.x as usize + x, p.at.y as usize + y);
                    let k = (tj * tw + ti) * 4;
                    img[py * w + px] = [texels[k], texels[k + 1], texels[k + 2], texels[k + 3]];
                    hits[py * w + px] += 1;
                }
            }
        }
        (w, h, img, hits)
    }

    /// The line's pieces of `at` (physical pixels).
    fn line(at: Rectangle, radius: f32, look: Look) -> (usize, usize, Vec<[u8; 4]>, Vec<u8>) {
        assembled(at, radius, 1.0, look)
    }

    /// How far in from the edge of a plate `w` × `h` with corners of `r`
    /// (physical pixels) a pixel whose centre is (`cx`, `cy`) from its corner
    /// is, and the edge's outward normal there: the whole plate at once, as
    /// the preview's `_geo`.
    fn edge(w: f64, h: f64, r: f64, cx: f64, cy: f64) -> (f64, (f64, f64)) {
        let (dx, dy) = (cx - w / 2.0, cy - h / 2.0);
        let (qx, qy) = (dx.abs() - (w / 2.0 - r), dy.abs() - (h / 2.0 - r));
        let (mx, my) = (qx.max(0.0), qy.max(0.0));
        let inside = -(mx.hypot(my) + qx.max(qy).min(0.0) - r);
        let l = mx.hypot(my).max(1e-9);
        let n = if qx > 0.0 && qy > 0.0 {
            (mx / l * dx.signum(), my / l * dy.signum())
        } else if qx >= qy {
            (dx.signum(), 0.0)
        } else {
            (0.0, dy.signum())
        };
        (inside, n)
    }

    /// The preview's `aro`, `aro_ext` or `aro_fino` (at full strength) at a
    /// pixel, the whole plate at once.
    #[allow(clippy::too_many_arguments)]
    fn whole(w: f64, h: f64, r: f64, bezel: f64, cx: f64, cy: f64, look: Look) -> [u8; 4] {
        let (inside, n) = edge(w, h, r, cx, cy);
        match look {
            Look::Widget { sunken, dark, soft } => lens::texel(inside, bezel, n, sunken, dark, soft),
            _ => lens::line_texel(inside, n, look),
        }
    }

    const fn widget(sunken: bool, dark: bool) -> Look {
        Look::Widget { sunken, dark, soft: false }
    }

    const fn soft(dark: bool) -> Look {
        Look::Widget { sunken: false, dark, soft: true }
    }

    /// A plate 100 × 55 with corners of 20 at 1.6: 160 × 88 physical
    /// pixels, corners of 32, a bezel of 24 (the widget's) or 18.72 (the
    /// softer card's).
    const PLATE: Rectangle = Rectangle { x: 0.0, y: 0.0, width: 160.0, height: 88.0 };

    #[test]
    fn the_widgets_lens_is_the_previews_aro() {
        assert_eq!(lens::bezel(20.0, false) * 1.6, 24.0);
        // (row, column, alpha, white) from `aro(100, 55, 20, tom, fundo)` of
        // the bancada's f70/previa/fim/base.py, rounded to 8 bits.
        let raised_light: &[(usize, usize, u8)] = &[
            (0, 80, 255), (1, 80, 144), (2, 80, 70), (3, 80, 30), (5, 80, 3), (87, 80, 206), (86, 80, 105),
            (85, 80, 51), (44, 0, 255), (44, 1, 144), (44, 159, 206), (44, 158, 105), (3, 3, 0), (30, 80, 0),
            (4, 20, 106), (84, 140, 188), (10, 1, 0), (9, 9, 173), (11, 11, 59), (77, 149, 121), (9, 150, 78),
        ];
        let raised_dark: &[(usize, usize, u8)] = &[
            (0, 80, 94), (1, 80, 48), (2, 80, 23), (87, 80, 69), (86, 80, 35), (44, 0, 94), (44, 159, 69),
            (4, 20, 35), (84, 140, 63), (9, 9, 104), (10, 10, 58), (78, 150, 73), (9, 150, 26), (30, 80, 0),
        ];
        let sunken_light: &[(usize, usize, u8, u8)] = &[
            (0, 80, 32, 0), (1, 80, 16, 0), (87, 80, 141, 255), (86, 80, 72, 255), (44, 0, 32, 0),
            (44, 159, 141, 255), (4, 20, 13, 0), (84, 140, 144, 255), (9, 9, 39, 0), (78, 150, 171, 255),
            (77, 149, 95, 255), (9, 150, 0, 0), (30, 80, 0, 0),
        ];
        let sunken_dark: &[(usize, usize, u8, u8)] = &[
            (0, 80, 59, 0), (2, 80, 14, 0), (87, 80, 47, 255), (44, 0, 59, 0), (44, 159, 47, 255),
            (4, 20, 24, 0), (84, 140, 48, 255), (9, 9, 71, 0), (78, 150, 57, 255), (76, 148, 11, 255),
        ];
        let near = |a: u8, b: u8| a.abs_diff(b) <= 1;
        for (dark, want) in [(false, raised_light), (true, raised_dark)] {
            let (w, _, img, _) = assembled(PLATE, 32.0, 24.0, widget(false, dark));
            for &(y, x, a) in want {
                let got = img[y * w + x];
                assert!(near(got[3], a), "raised {dark} ({y}, {x}): {} vs {a}", got[3]);
                assert!(got[3] == 0 || got[0] == 255, "white");
            }
        }
        for (dark, want) in [(false, sunken_light), (true, sunken_dark)] {
            let (w, _, img, _) = assembled(PLATE, 32.0, 24.0, widget(true, dark));
            for &(y, x, a, white) in want {
                let got = img[y * w + x];
                assert!(near(got[3], a), "sunken {dark} ({y}, {x}): {} vs {a}", got[3]);
                if a > 0 {
                    assert!(near(got[0], white), "sunken {dark} ({y}, {x}): white {} vs {white}", got[0]);
                }
            }
        }
    }

    #[test]
    fn the_widgets_lens_is_lit_from_the_top_left_and_sunken_from_the_bottom_right() {
        let (w, _, img, _) = assembled(PLATE, 32.0, 24.0, widget(false, true));
        let a = |x: usize, y: usize| img[y * w + x][3];
        // Strongest at the edge, gone past the bezel.
        for (x, y) in [(80, 0), (0, 44), (80, 87), (159, 44)] {
            let inward = |k: usize| match (x, y) {
                (_, 0) => a(x, k),
                (0, _) => a(k, y),
                (_, 87) => a(x, 87 - k),
                _ => a(159 - k, y),
            };
            assert!(inward(0) > 0 && (1..24).all(|k| inward(k) <= inward(k - 1)), "({x}, {y})");
            assert!((24..40).all(|k| inward(k) == 0), "({x}, {y})");
        }
        assert!(a(80, 0) > a(80, 87) && a(0, 44) > a(159, 44));
        assert!(a(9, 9) > a(150, 78));
        for dark in [false, true] {
            let (w, _, img, _) = assembled(PLATE, 32.0, 24.0, widget(true, dark));
            let px = |x: usize, y: usize| img[y * w + x];
            for (x, y) in [(80, 87), (159, 44), (150, 78)] {
                assert!(px(x, y)[3] > 0 && px(x, y)[0] == 255, "light at ({x}, {y}): {:?}", px(x, y));
            }
            for (x, y) in [(80, 0), (0, 44), (9, 9)] {
                assert!(px(x, y)[3] > 0 && px(x, y)[0] == 0, "shade at ({x}, {y}): {:?}", px(x, y));
            }
        }
    }

    #[test]
    fn the_cards_lens_is_the_previews_aro_ext() {
        // The widget's bezel and brightness times 0.78: 0.585 of the radius.
        assert!(close(lens::bezel(20.0, true), 11.7, 1e-4));
        assert_eq!(lens::bezel(2.0, true), 2.0, "two logical pixels the least");
        // (row, column, alpha) from `aro_ext(100, 55, 20, tom)` of the
        // bancada's f70/previa/fim/fino.py, rounded to 8 bits.
        let light: &[(usize, usize, u8)] = &[
            (0, 80, 200), (1, 80, 84), (2, 80, 30), (3, 80, 9), (5, 80, 0), (87, 80, 146), (86, 80, 61),
            (85, 80, 22), (44, 0, 200), (44, 1, 84), (44, 159, 146), (44, 158, 61), (3, 3, 0), (30, 80, 0),
            (4, 20, 51), (84, 140, 124), (10, 1, 0), (9, 9, 173), (11, 11, 21), (77, 149, 69), (9, 150, 58),
            (78, 150, 163),
        ];
        let dark: &[(usize, usize, u8)] = &[
            (0, 80, 67), (1, 80, 28), (2, 80, 10), (3, 80, 3), (5, 80, 0), (87, 80, 49), (86, 80, 20),
            (85, 80, 7), (44, 0, 67), (44, 1, 28), (44, 159, 49), (44, 158, 20), (3, 3, 0), (30, 80, 0),
            (4, 20, 17), (84, 140, 41), (10, 1, 0), (9, 9, 78), (11, 11, 7), (77, 149, 23), (9, 150, 19),
            (78, 150, 54),
        ];
        for (dark, want) in [(false, light), (true, dark)] {
            let (w, _, img, _) = assembled(PLATE, 32.0, lens::bezel(20.0, true) * 1.6, soft(dark));
            for &(y, x, a) in want {
                let got = img[y * w + x];
                assert!(got[3].abs_diff(a) <= 1, "dark {dark} ({y}, {x}): {} vs {a}", got[3]);
                assert!(got[3] == 0 || got[0] == 255, "white");
            }
        }
    }

    #[test]
    fn the_line_is_the_previews_aro_fino() {
        // (row, column, alpha, white) from `aro_fino(100, 55, 20, tom,
        // fundo)` of the bancada's f70/previa/fim/fino.py; the dark tone's
        // with `FINO_A` 0.29 and `FUNDO_LUZ` 0.145.
        let raised_light: &[(usize, usize, u8)] = &[
            (0, 80, 80), (1, 80, 0), (87, 80, 58), (86, 80, 0), (44, 0, 80), (44, 1, 0), (44, 159, 58),
            (44, 158, 0), (0, 20, 0), (87, 140, 0), (9, 9, 69), (10, 9, 63), (78, 150, 49), (77, 149, 0),
            (9, 150, 17), (78, 9, 17), (5, 5, 0), (30, 80, 0),
        ];
        let raised_dark: &[(usize, usize, u8)] = &[
            (0, 80, 58), (1, 80, 0), (87, 80, 42), (44, 0, 58), (44, 159, 42), (9, 9, 50), (10, 9, 46),
            (78, 150, 35), (77, 149, 0), (9, 150, 13), (78, 9, 13), (5, 5, 0),
        ];
        let sunken_light: &[(usize, usize, u8, u8)] = &[
            (0, 80, 25, 0), (1, 80, 0, 0), (87, 80, 64, 255), (86, 80, 0, 0), (44, 0, 26, 0), (44, 159, 64, 255),
            (9, 9, 17, 0), (10, 9, 16, 0), (78, 150, 43, 255), (77, 149, 0, 0), (9, 150, 0, 0), (78, 9, 0, 0),
        ];
        let sunken_dark: &[(usize, usize, u8, u8)] = &[
            (0, 80, 64, 0), (87, 80, 37, 255), (44, 0, 64, 0), (44, 159, 37, 255), (9, 9, 43, 0), (10, 9, 40, 0),
            (78, 150, 25, 255), (9, 150, 0, 0), (78, 9, 0, 0),
        ];
        let strength = |a: u8, of: f32| (f32::from(a) * of).round() as u8;
        for (i, want) in [raised_light, raised_dark].into_iter().enumerate() {
            let (w, _, img, _) = line(PLATE, 32.0, Look::Raised);
            for &(y, x, a) in want {
                let got = strength(img[y * w + x][3], lens::RAISED[i]);
                assert!(got.abs_diff(a) <= 1, "raised {i} ({y}, {x}): {got} vs {a}");
            }
        }
        for (i, want) in [sunken_light, sunken_dark].into_iter().enumerate() {
            let (w, _, light, _) = line(PLATE, 32.0, Look::Light);
            let (_, _, shade, _) = line(PLATE, 32.0, Look::Shade);
            for &(y, x, a, white) in want {
                let (l, s) = (light[y * w + x], shade[y * w + x]);
                assert!(l[3] == 0 || s[3] == 0, "light or shade, never both");
                let (got, colour) = if l[3] > 0 {
                    (strength(l[3], lens::SUNKEN_LIGHT[i]), l[0])
                } else {
                    (strength(s[3], lens::SUNKEN_SHADE[i]), s[0])
                };
                assert!(got.abs_diff(a) <= 1, "sunken {i} ({y}, {x}): {got} vs {a}");
                if a > 0 {
                    assert_eq!(colour, white, "sunken {i} ({y}, {x})");
                }
            }
        }
    }

    #[test]
    fn nine_pieces_draw_what_the_whole_plate_would() {
        // On whole pixels and off them, a capsule, a square-ish plate, a
        // small radius whose bezel is its two pixels.
        let plates = [
            (PLATE, 32.0, 18.75),
            (Rectangle { x: 3.25, y: 7.5, width: 120.5, height: 48.0 }, 24.0, 18.0),
            (Rectangle { x: 0.75, y: 0.25, width: 300.0, height: 38.5 }, 19.25, 14.5),
            (Rectangle { x: 1.0, y: 2.0, width: 40.0, height: 40.0 }, 20.0, 15.0),
            (Rectangle { x: 0.5, y: 0.5, width: 64.0, height: 30.0 }, 4.0, 4.0),
            (Rectangle { x: 0.25, y: 0.75, width: 20.5, height: 10.0 }, 0.5, 2.0),
        ];
        let looks = [
            widget(false, false),
            widget(false, true),
            widget(true, false),
            widget(true, true),
            soft(false),
            soft(true),
            Look::Raised,
            Look::Light,
            Look::Shade,
        ];
        for (at, radius, bezel) in plates {
            for look in looks {
                let bezel = if matches!(look, Look::Widget { .. }) { bezel } else { 1.0 };
                let (w, h, img, hits) = assembled(at, radius, bezel, look);
                for y in 0..h {
                    for x in 0..w {
                        // The pixel's centre, from the plate's corner.
                        let (cx, cy) = (x as f64 + 0.5 - f64::from(at.x), y as f64 + 0.5 - f64::from(at.y));
                        let f = f64::from;
                        let want = whole(f(at.width), f(at.height), f(radius), f(bezel), cx, cy, look);
                        let got = img[y * w + x];
                        assert!(hits[y * w + x] <= 1, "{at:?}: ({x}, {y}) drawn twice");
                        assert!(
                            got[3].abs_diff(want[3]) <= 1 && (want[3] == 0 || got[0].abs_diff(want[0]) <= 1),
                            "{at:?} r {radius} {look:?} at ({x}, {y}): {got:?} vs {want:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_cards_lens_is_lit_from_the_top_left() {
        let (w, _, img, _) = assembled(PLATE, 32.0, 18.75, soft(true));
        let a = |x: usize, y: usize| img[y * w + x][3];
        // Strongest at the edge, gone past the bezel.
        for (x, y) in [(80, 0), (0, 44), (80, 87), (159, 44)] {
            let inward = |k: usize| match (x, y) {
                (_, 0) => a(x, k),
                (0, _) => a(k, y),
                (_, 87) => a(x, 87 - k),
                _ => a(159 - k, y),
            };
            assert!(inward(0) > 0 && (1..19).all(|k| inward(k) <= inward(k - 1)), "({x}, {y})");
            assert!((19..40).all(|k| inward(k) == 0), "({x}, {y})");
        }
        assert!(a(80, 0) > a(80, 87) && a(0, 44) > a(159, 44));
        assert!(a(9, 9) > a(150, 78));
    }

    /// The line takes one physical pixel: on the grid one pixel, off it two
    /// that add up to one; never deeper, corners included.
    #[test]
    fn the_line_is_one_physical_pixel_wide() {
        let quarter = |v: f32| (v * 4.0).round() / 4.0;
        for s in [1.0f32, 1.5, 1.6, 2.0] {
            for y0 in [17.0f32, 17.3, 17.55] {
                let b = Rectangle { x: 16.3, y: y0, width: 196.0, height: 54.0 } * Transformation::scale(s);
                // As `lens::place` puts it: on quarter pixels.
                let (x, y) = (quarter(b.x), quarter(b.y));
                let at = Rectangle { x, y, width: quarter(b.x + b.width) - x, height: quarter(b.y + b.height) - y };
                let r = quarter(12.0 * s);
                for look in [Look::Raised, Look::Light, Look::Shade] {
                    let (w, h, img, _) = line(at, r, look);
                    let a = |x: usize, y: usize| img[y * w + x][3];
                    for y in 0..h {
                        for x in 0..w {
                            let (cx, cy) = (x as f64 + 0.5 - f64::from(at.x), y as f64 + 0.5 - f64::from(at.y));
                            let (inside, _) = edge(f64::from(at.width), f64::from(at.height), f64::from(r), cx, cy);
                            if !(-0.5..1.5).contains(&inside) {
                                assert_eq!(a(x, y), 0, "{s} {y0} {look:?} ({x}, {y}): {inside}");
                            }
                        }
                    }
                    // Across each straight side: the side's strength, once,
                    // in one pixel or two.
                    let (mx, my) = ((at.x + at.width / 2.0) as usize, (at.y + at.height / 2.0) as usize);
                    let sides: [(&str, Vec<u8>, (f64, f64)); 4] = [
                        ("top", (0..my).map(|y| a(mx, y)).collect(), (0.0, -1.0)),
                        ("bottom", (my..h).map(|y| a(mx, y)).collect(), (0.0, 1.0)),
                        ("left", (0..mx).map(|x| a(x, my)).collect(), (-1.0, 0.0)),
                        ("right", (mx..w).map(|x| a(x, my)).collect(), (1.0, 0.0)),
                    ];
                    for (name, across, n) in sides {
                        let want = f32::from(lens::line_texel(0.5, n, look)[3]);
                        let sum: f32 = across.iter().map(|a| f32::from(*a)).sum();
                        let lit = across.iter().filter(|a| **a > 0).count();
                        assert!((sum - want).abs() <= 2.0, "{s} {y0} {look:?} {name}: {sum} vs {want}");
                        assert!(lit <= 2, "{s} {y0} {look:?} {name}: {lit} pixels");
                        if name == "top" && want > 0.0 && at.y == at.y.floor() {
                            assert_eq!(lit, 1, "{s} {y0} {look:?}: on the grid, one pixel");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn raised_the_line_is_brighter_top_left_sunken_the_other_way() {
        let (w, _, img, _) = line(PLATE, 32.0, Look::Raised);
        let a = |x: usize, y: usize| img[y * w + x][3];
        // Top and left over bottom and right; the top-left corner over the
        // bottom-right one (both on the arc's diagonal).
        assert!(a(80, 0) > a(80, 87) && a(0, 44) > a(159, 44));
        assert!(a(9, 9) > a(150, 78), "{} {}", a(9, 9), a(150, 78));
        assert!(a(80, 0) > 190, "the top near full: {}", a(80, 0));
        // Sunken: the light at the bottom right, the shade at the top left.
        let (_, _, light, _) = line(PLATE, 32.0, Look::Light);
        let (_, _, shade, _) = line(PLATE, 32.0, Look::Shade);
        let l = |x: usize, y: usize| light[y * w + x];
        let k = |x: usize, y: usize| shade[y * w + x];
        for (x, y) in [(80, 87), (159, 44), (150, 78)] {
            assert!(l(x, y)[3] > 100 && l(x, y)[0] == 255 && k(x, y)[3] == 0, "light at ({x}, {y})");
        }
        for (x, y) in [(80, 0), (0, 44), (9, 9)] {
            assert!(k(x, y)[3] > 100 && k(x, y)[0] == 0 && l(x, y)[3] == 0, "shade at ({x}, {y})");
        }
        // Where the edge runs along the light, neither.
        assert_eq!((l(150, 9)[3], k(150, 9)[3], l(9, 78)[3], k(9, 78)[3]), (0, 0, 0, 0));
        // At their tone's strength: raised 0.40 light, 0.29 dark; sunken the
        // light 0.25 / 0.145 and the shade 0.10 / 0.25.
        let b = Rectangle { x: 16.0, y: 17.0, width: 196.0, height: 54.0 };
        for (tone, raised, lit, dim) in [(0.0f32, 0.40, 0.25, 0.10), (1.0, 0.29, 0.145, 0.25)] {
            let mut r = Recorder::default();
            draw(&mut r, b, 27.0, &Relief { lens: Some(Lens::raised(tone).with_edge(Edge::Line)), ..lit_plate() }, 1.6);
            assert!(r.images.iter().all(|(i, _)| close(i.opacity, raised, 1e-6)), "{tone}");
            let mut r = Recorder::default();
            draw(&mut r, b, 27.0, &Relief { lens: Some(Lens::sunken(tone).with_edge(Edge::Line)), ..lit_plate() }, 1.6);
            // On a capsule, the light in two corners at the bottom and the
            // right and along the bottom, the shade so at the top and the left.
            assert_eq!(r.images.len(), 8);
            let (with_light, with_shade) = r.images.split_at(4);
            assert!(with_light.iter().all(|(i, _)| close(i.opacity, lit, 1e-6)), "{tone}");
            assert!(with_shade.iter().all(|(i, _)| close(i.opacity, dim, 1e-6)), "{tone}");
        }
    }

    /// A plate with no crescents: what is drawn is the line alone.
    fn lit_plate() -> Relief {
        lit(Color::TRANSPARENT, Color::TRANSPARENT)
    }

    fn bubble(tone: f32) -> Relief {
        Relief {
            fill: [white(0.40), white(0.24), white(0.20)],
            mid: 0.55,
            ring: white(0.30),
            top: white(0.85),
            bottom: white(0.22),
            wire: Color { a: 0.06, ..Color::BLACK },
            shadows: [Shadow::default(); 2],
            lens: Some(Lens::raised(tone)),
        }
    }

    /// A topbar popup's bubble: its lens the line.
    fn line_bubble(tone: f32) -> Relief {
        Relief { lens: Some(Lens::raised(tone).with_edge(Edge::Line)), ..bubble(tone) }
    }

    #[test]
    fn the_lens_takes_the_place_of_the_ring_and_the_wire() {
        let b = Rectangle { x: 16.0, y: 17.0, width: 196.0, height: 54.0 };
        // The crescents' corners and the lens's pieces: on a capsule 4
        // corners and the top and the bottom, the widget's (by default) or
        // the line's.
        let widget_n = lens::place(b * Transformation::scale(1.5), 27.0 * 1.5, lens::bezel(27.0, false) * 1.5).len();
        let line_n = lens::place_line(b * Transformation::scale(1.5), 27.0 * 1.5).len();
        for (relief, n, opacity) in [(bubble(0.0), widget_n, 1.0), (line_bubble(0.0), line_n, lens::RAISED[0])] {
            let mut r = Recorder::default();
            draw(&mut r, b, 27.0, &relief, 1.5);
            assert!(r.quads.iter().all(|(q, _)| q.border.width == 0.0), "no ring, no wire");
            assert!(r.quads.iter().all(|(q, _)| q.bounds.width <= b.width + 1e-3), "nothing outside the plate");
            assert_eq!(n, 6);
            assert_eq!(r.images.len(), 4 + n);
            for (img, bounds) in &r.images[4..] {
                assert!(img.snap && img.filter_method == image::FilterMethod::Nearest);
                assert!(close(img.opacity, opacity, 1e-6));
                for v in [bounds.x, bounds.y, bounds.width, bounds.height] {
                    assert!(close(v * 1.5, (v * 1.5).round(), 1e-3), "{bounds:?}");
                }
            }
        }
        // Without it, as before.
        let mut r = Recorder::default();
        draw(&mut r, b, 27.0, &Relief { lens: None, ..bubble(0.0) }, 1.5);
        assert_eq!(r.quads.iter().filter(|(q, _)| q.border.width > 0.0).count(), 2);
        assert_eq!(r.images.len(), 4);
    }

    #[test]
    fn a_redraw_or_a_tone_turning_makes_no_new_image() {
        lens::forget();
        let b = Rectangle { x: 16.3, y: 17.0, width: 196.0, height: 54.0 };
        // The widget's lens: the dark tone's pieces once, both faded while
        // turning, none new.
        for s in [1.0f32, 1.5, 1.6, 2.0] {
            let n = lens::place(b * Transformation::scale(s), 27.0 * s, lens::bezel(27.0, false) * s).len();
            let mut r = Recorder::default();
            draw(&mut r, b, 27.0, &bubble(0.0), s);
            let (_, _, made) = lens::cached();
            draw(&mut r, b, 27.0, &bubble(0.0), s);
            draw(&mut r, b, 27.0, &bubble(1.0), s);
            let (_, _, both) = lens::cached();
            assert!(both - made <= n as u64, "the dark tone's pieces, once");
            for t in [0.1f32, 0.25, 0.5, 0.75, 0.9] {
                r.images.clear();
                draw(&mut r, b, 27.0, &bubble(t), s);
                assert_eq!(lens::cached().2, both, "{s} {t}");
                let lens_images: Vec<f32> = r.images[4..].iter().map(|(i, _)| i.opacity).collect();
                assert_eq!(lens_images.len(), 2 * n);
                assert!(lens_images[..n].iter().all(|o| close(*o, 1.0 - t, 1e-6)));
                assert!(lens_images[n..].iter().all(|o| close(*o, t, 1e-6)));
            }
        }
        // The line: one tone's images, the tone their opacity.
        let well = |tone: f32| Relief { lens: Some(Lens::sunken(tone).with_edge(Edge::Line)), ..lit_plate() };
        let bubble = line_bubble;
        for s in [1.0f32, 1.5, 1.6, 2.0] {
            let n = lens::place_line(b * Transformation::scale(s), 27.0 * s).len();
            let mut r = Recorder::default();
            draw(&mut r, b, 27.0, &bubble(0.0), s);
            r.images.clear();
            draw(&mut r, b, 27.0, &well(0.0), s);
            let sunken = r.images.len();
            assert!(sunken > 0 && sunken < 2 * n, "{s}: {sunken}: no image for a piece without light");
            let made = lens::cached().2;
            // Drawn again, in the other tone, or turning: the same images,
            // as many, only their opacity moving.
            for t in [0.0f32, 1.0, 0.1, 0.25, 0.5, 0.75, 0.9] {
                r.images.clear();
                draw(&mut r, b, 27.0, &bubble(t), s);
                assert_eq!(lens::cached().2, made, "{s} {t}");
                assert_eq!(r.images.len(), 4 + n, "one tone's images, never both");
                let want = lens::RAISED[0] + (lens::RAISED[1] - lens::RAISED[0]) * t;
                assert!(r.images[4..].iter().all(|(i, _)| close(i.opacity, want, 1e-6)), "{s} {t}");
                r.images.clear();
                draw(&mut r, b, 27.0, &well(t), s);
                assert_eq!(lens::cached().2, made, "{s} {t}");
                assert_eq!(r.images.len(), sunken);
            }
        }
        // A card's outline, the widget's or the softer one: both tones'
        // pieces once, faded into each other.
        let card = Rectangle { x: 0.0, y: 0.0, width: 340.0, height: 593.0 };
        for edge in [Edge::Widget, Edge::Soft] {
            let lens = |t: f32| Lens::raised(t).with_edge(edge);
            let mut r = Recorder::default();
            draw_lens(&mut r, card, 36.0, lens(0.0), 1.6);
            draw_lens(&mut r, card, 36.0, lens(1.0), 1.6);
            let made = lens::cached().2;
            r.images.clear();
            draw_lens(&mut r, card, 36.0, lens(0.0), 1.6);
            assert_eq!(r.images.len(), 8);
            r.images.clear();
            draw_lens(&mut r, card, 36.0, lens(0.4), 1.6);
            assert_eq!(lens::cached().2, made);
            assert_eq!(r.images.len(), 16);
            assert!(r.images[..8].iter().all(|(i, _)| close(i.opacity, 0.6, 1e-6)));
            assert!(r.images[8..].iter().all(|(i, _)| close(i.opacity, 0.4, 1e-6)));
        }
        // The softer card's images are its own: none shared with the widget's.
        let mut r = Recorder::default();
        draw_lens(&mut r, card, 36.0, Lens::raised(0.0), 1.6);
        let widget: Vec<_> = r.images.iter().map(|(i, _)| i.handle.id()).collect();
        r.images.clear();
        draw_lens(&mut r, card, 36.0, Lens::raised(0.0).with_edge(Edge::Soft), 1.6);
        assert!(r.images.iter().all(|(i, _)| !widget.contains(&i.handle.id())));
    }

    /// The Control Center of [`control_center`] with its bubbles (the ten
    /// tiles and the player) on the lens: the widget's, and the line a
    /// topbar popup opts into.
    #[test]
    fn a_control_center_on_the_lens_costs_few_primitives() {
        let cc = control_center();
        let plain = lit(white(0.85), white(0.22));
        for s in [1.0f32, 1.5, 1.6, 2.0] {
            for (edge, tone) in [(Edge::Widget, 0.0f32), (Edge::Widget, 0.5), (Edge::Line, 0.0), (Edge::Line, 0.5)] {
                rim::forget();
                lens::forget();
                let with_lens = Relief { lens: Some(Lens::raised(tone).with_edge(edge)), ..plain };
                let mut r = Recorder::default();
                let cold = std::time::Instant::now();
                for (i, (b, radius)) in cc.iter().enumerate() {
                    let relief = if i < 10 || i == 22 { &with_lens } else { &plain };
                    draw(&mut r, *b, *radius, relief, s);
                }
                let cold = cold.elapsed();
                let (quads, images) = (r.quads.len(), r.images.len());
                let (pieces, bytes, made) = lens::cached();
                const N: u32 = 200;
                let warm = std::time::Instant::now();
                for _ in 0..N {
                    r.quads.clear();
                    r.images.clear();
                    for (i, (b, radius)) in cc.iter().enumerate() {
                        let relief = if i < 10 || i == 22 { &with_lens } else { &plain };
                        draw(&mut r, *b, *radius, relief, s);
                    }
                }
                let warm = warm.elapsed() / N;
                assert_eq!(lens::cached().2, made, "nothing new once drawn");
                println!(
                    "{edge:?} @{s} tone {tone}: {} plates, 11 on the lens; {quads} quads + {images} images = {} primitives; \
                     {pieces} lens pieces cached = {bytes} B ({:.1} KiB), cold {cold:?}, warm {warm:?} per frame",
                    cc.len(),
                    quads + images,
                    bytes as f32 / 1024.0,
                );
                // Eight pieces a lens, shared by the plates of one size;
                // sixteen while the widget's turns, the line's at any tone.
                let per = if tone > 0.0 && edge == Edge::Widget { 16 } else { 8 };
                assert!(images <= 4 * cc.len() + per * 11);
                assert!(pieces <= per * 11, "{pieces}");
            }
        }
    }
}
