// SPDX-License-Identifier: GPL-3.0-or-later
//! Plates with continuous corners: a superellipse in place of the arc of a
//! circle ([`EXPONENT`], over [`REACH`] times the radius), for the on-screen
//! keyboard's card and keys (F80). The material is the one of
//! [`crate::relief`], the same words of a [`Relief`]: a gradient, a crescent
//! of one physical pixel along the top and the bottom, a wire outside, short
//! shadows and the light of the lens. [`crate::relief`] itself is as it was.
//!
//! The quads of the renderer have round corners, so all of a plate is one
//! image, rasterized once in the window's physical pixels (the approved
//! preview's `sprite`) and cut in three: its two ends, and the column between
//! them stretched, so that a wide plate costs no more than a short one. Two
//! plates are laid over each other in the order they are drawn: everything
//! here goes to the renderer as an image (a quad would be drawn under every
//! image of its layer).

use std::cell::RefCell;
use std::collections::HashMap;

use cosmic::iced::advanced::image;
use cosmic::iced::advanced::renderer;
use cosmic::iced::{Color, Rectangle, Shadow, Vector};

use crate::frame::in_window;
use crate::relief::Relief;

/// The exponent of the corner: 2 is a circle's.
pub const EXPONENT: f64 = 2.5;
/// How much further than its radius a corner starts, so that it looks as
/// round as a circle's.
pub const REACH: f64 = 1.12;

/// What a plate is made of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plate {
    /// Its `ring` is not drawn, nor a lens that is sunken.
    pub relief: Relief,
    /// How strong the light of the relief's lens is.
    pub rim: f32,
    /// A third shadow.
    pub also: Shadow,
    /// The darkest what is outside the plate may be
    /// ([`crate::palette::popup_shadow_ceiling`]).
    pub ceiling: f32,
}

impl Plate {
    pub fn new(relief: Relief) -> Plate {
        Plate { relief, rim: 1.0, also: Shadow::default(), ceiling: 1.0 }
    }

    /// Nothing but `color`.
    pub fn flat(color: Color) -> Plate {
        Plate::new(Relief {
            fill: [color; 3],
            mid: 0.5,
            ring: Color::TRANSPARENT,
            top: Color::TRANSPARENT,
            bottom: Color::TRANSPARENT,
            wire: Color::TRANSPARENT,
            shadows: [Shadow::default(); 2],
            lens: None,
        })
    }

    fn shadows(&self) -> impl Iterator<Item = Shadow> {
        let [a, b] = self.relief.shadows;
        [a, b, self.also].into_iter().filter(|s| s.color.a > 0.0)
    }

    /// Every number of it, to tell two apart.
    fn bits(&self) -> Vec<u32> {
        let r = &self.relief;
        let color = |c: Color| [c.r, c.g, c.b, c.a].map(f32::to_bits);
        let mut v = Vec::with_capacity(48);
        v.extend(r.fill.into_iter().chain([r.top, r.bottom, r.wire]).flat_map(color));
        for s in self.shadows() {
            v.extend(color(s.color));
            v.extend([s.offset.x, s.offset.y, s.blur_radius].map(f32::to_bits));
        }
        v.extend([r.mid, self.rim, self.ceiling, r.lens.map_or(-1.0, |l| l.tone)].map(f32::to_bits));
        v
    }
}

/// A plate of `width` × `height` with corners of `radius`, in physical pixels,
/// moved by `offset`.
#[derive(Debug, Clone, Copy)]
struct Shape {
    width: f64,
    height: f64,
    radius: f64,
    offset: Vector<f64>,
}

impl Shape {
    /// How far inside the edge the point is (negative, outside), and which way
    /// the edge there faces.
    fn at(&self, x: f64, y: f64) -> (f64, (f64, f64)) {
        let dx = x - self.width / 2.0 - self.offset.x;
        let dy = y - self.height / 2.0 - self.offset.y;
        let r = (self.radius * REACH).min(self.width / 2.0).min(self.height / 2.0);
        let (qx, qy) = (dx.abs() - (self.width / 2.0 - r), dy.abs() - (self.height / 2.0 - r));
        if qx > 0.0 && qy > 0.0 {
            let f = (qx.powf(EXPONENT) + qy.powf(EXPONENT)).powf(1.0 / EXPONENT).max(1e-9);
            let (gx, gy) = ((qx / f).powf(EXPONENT - 1.0), (qy / f).powf(EXPONENT - 1.0));
            let g = gx.hypot(gy).max(1e-6);
            ((r - f) / g, (gx / g * dx.signum(), gy / g * dy.signum()))
        } else if qx >= qy {
            (r - qx, (dx.signum(), 0.0))
        } else {
            (r - qy, (0.0, dy.signum()))
        }
    }

    fn covers(&self, x: f64, y: f64) -> f64 {
        (self.at(x, y).0 + 0.5).clamp(0.0, 1.0)
    }
}

/// `src` (`w` wide) blurred by a Gaussian of `sigma`, both ways.
fn blur(src: &[f32], w: usize, sigma: f64) -> Vec<f32> {
    if sigma < 0.05 || w == 0 {
        return src.to_vec();
    }
    let h = src.len() / w;
    let n = (3.0 * sigma + 0.5) as i64;
    let mut kernel: Vec<f32> = (-n..=n).map(|i| (-0.5 * (i as f64 / sigma).powi(2)).exp() as f32).collect();
    let sum: f32 = kernel.iter().sum();
    kernel.iter_mut().for_each(|k| *k /= sum);
    let mut across = vec![0.0f32; src.len()];
    for (row, out) in src.chunks_exact(w).zip(across.chunks_exact_mut(w)) {
        for (i, k) in kernel.iter().enumerate() {
            let shift = i as i64 - n;
            // Nothing past the edges: the image has room for all of it.
            let from = (-shift).clamp(0, w as i64) as usize;
            let to = (w as i64 - shift).clamp(0, w as i64) as usize;
            if from < to {
                let src = &row[(from as i64 + shift) as usize..(to as i64 + shift) as usize];
                out[from..to].iter_mut().zip(src).for_each(|(o, s)| *o += k * s);
            }
        }
    }
    let mut out = vec![0.0f32; src.len()];
    for y in 0..h {
        for (i, k) in kernel.iter().enumerate() {
            let from = y as i64 + i as i64 - n;
            if (0..h as i64).contains(&from) {
                let from = from as usize * w;
                let row = &across[from..from + w];
                out[y * w..(y + 1) * w].iter_mut().zip(row).for_each(|(o, s)| *o += k * s);
            }
        }
    }
    out
}

/// `color`, as opaque as `a`, over `under` (straight).
fn over(under: &mut [f64; 4], rgb: [f64; 3], a: f64) {
    if a <= 0.0 {
        return;
    }
    let out = a + under[3] * (1.0 - a);
    for (u, c) in under.iter_mut().zip(rgb) {
        *u = (c * a + *u * (out - a)) / out;
    }
    under[3] = out;
}

fn rgb(c: Color) -> [f64; 3] {
    [c.r, c.g, c.b].map(f64::from)
}

/// The light of the lens of a widget (`glass_shape.frag`'s rim, as
/// `relief::lens` has it), `inside` physical pixels in.
fn lens_light(inside: f64, (nx, ny): (f64, f64), bezel: f64, tone: f64) -> f64 {
    let x = inside.max(0.0) / bezel;
    if x >= 1.0 {
        return 0.0;
    }
    let s = 1.0 - x;
    let s3 = s * s * s;
    let rest = (1.0 - s3 * s).max(1e-6);
    let steep = (2.0 * s3 * rest.sqrt().sqrt() / rest).atan();
    let facing = (-nx - ny) / std::f64::consts::SQRT_2;
    let lit = facing.max(0.0) + 0.6 * (-facing).max(0.0);
    let strength = 2.4 + (0.8 - 2.4) * tone.clamp(0.0, 1.0);
    (0.9 * (1.0 - steep.cos()).max(0.0).powi(5) * (0.25 + 0.75 * lit) * strength).clamp(0.0, 1.0)
}

/// How far out of the plate it draws, physical pixels.
fn margin(plate: &Plate, scale: f64) -> u32 {
    let shadow = plate
        .shadows()
        .map(|s| {
            let off = f64::from(s.offset.x.abs().max(s.offset.y.abs()));
            (off + 1.5 * f64::from(s.blur_radius)) * scale
        })
        .fold(0.0, f64::max);
    shadow.ceil() as u32 + 2
}

/// The whole of a plate of `width` × `height`, straight RGBA, with `m` pixels
/// around it.
fn raster(plate: &Plate, width: u32, height: u32, radius: f64, scale: f64, m: u32) -> Vec<u8> {
    let r = &plate.relief;
    let shape = Shape { width: width.into(), height: height.into(), radius, offset: Vector::new(0.0, 0.0) };
    let moved = |x: f64, y: f64| Shape { offset: Vector::new(x, y), ..shape };
    let (w, h) = ((width + 2 * m) as usize, (height + 2 * m) as usize);
    let at = |i: usize, j: usize| (i as f64 + 0.5 - f64::from(m), j as f64 + 0.5 - f64::from(m));
    let shadows: Vec<(Shadow, Vec<f32>)> = plate
        .shadows()
        .map(|s| {
            let shape = moved(f64::from(s.offset.x) * scale, f64::from(s.offset.y) * scale);
            let mut cover = Vec::with_capacity(w * h);
            for j in 0..h {
                cover.extend((0..w).map(|i| {
                    let (x, y) = at(i, j);
                    shape.covers(x, y) as f32
                }));
            }
            (s, blur(&cover, w, f64::from(s.blur_radius) / 2.0 * scale))
        })
        .collect();
    let bezel = (0.75 * radius).max(2.0 * scale);
    let mid = f64::from(r.mid.clamp(0.01, 0.99));
    let edges = [(r.top, 1.0), (r.bottom, -1.0)].map(|(c, dy)| (c, dy, moved(0.0, dy)));
    let mut out = Vec::with_capacity(w * h * 4);
    for j in 0..h {
        for i in 0..w {
            let (x, y) = at(i, j);
            let (inside, n) = shape.at(x, y);
            let cover = (inside + 0.5).clamp(0.0, 1.0);
            let mut px = [0.0; 4];
            if cover < 1.0 {
                for (s, blurred) in &shadows {
                    over(&mut px, rgb(s.color), f64::from(blurred[j * w + i]) * f64::from(s.color.a) * (1.0 - cover));
                }
                let wire = (inside + 1.5).clamp(0.0, 1.0) * (1.0 - cover);
                over(&mut px, rgb(r.wire), wire * f64::from(r.wire.a));
                px[3] = px[3].min(f64::from(plate.ceiling));
            }
            if cover > 0.0 {
                let v = (y / shape.height).clamp(0.0, 1.0);
                let (a, b, t) = if v < mid { (r.fill[0], r.fill[1], v / mid) } else { (r.fill[1], r.fill[2], (v - mid) / (1.0 - mid)) };
                let mix = |a: f32, b: f32| f64::from(a) + (f64::from(b) - f64::from(a)) * t;
                over(&mut px, [mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b)], cover * mix(a.a, b.a));
                for (color, dy, moved) in &edges {
                    if color.a > 0.0 && n.1 * dy < 0.0 {
                        let from_top = n.0.abs().atan2(n.1.abs()).to_degrees();
                        let band = (cover - moved.covers(x, y)).clamp(0.0, 1.0);
                        over(&mut px, rgb(*color), band * ((70.0 - from_top) / 30.0).clamp(0.0, 1.0) * f64::from(color.a));
                    }
                }
                if let Some(lens) = r.lens.filter(|l| !l.sunken) {
                    over(&mut px, [1.0; 3], lens_light(inside, n, bezel, lens.tone.into()) * cover * f64::from(plate.rim));
                }
            }
            out.extend(px.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
        }
    }
    out
}

/// A plate rasterized: up to three images side by side.
#[derive(Clone)]
struct Pieces {
    margin: u32,
    left: (u32, image::Handle),
    /// One column, stretched, and the right end; a short plate is all `left`.
    rest: Option<(image::Handle, u32, image::Handle)>,
    bytes: usize,
}

/// How far into the plate its ends reach: past it every column is the same.
fn end(plate: &Plate, radius: f64, scale: f64) -> u32 {
    let blur = plate.shadows().map(|s| 1.5 * f64::from(s.blur_radius) * scale + f64::from(s.offset.x.abs()) * scale);
    ((radius * REACH).max(2.0 * scale) + blur.fold(0.0, f64::max)).ceil() as u32 + 1
}

fn make(plate: &Plate, width: u32, height: u32, radius: f64, scale: f64) -> Pieces {
    let m = margin(plate, scale);
    let end = end(plate, radius, scale);
    let h = height + 2 * m;
    if width <= 2 * end + 1 {
        let pixels = raster(plate, width, height, radius, scale, m);
        let w = width + 2 * m;
        return Pieces { margin: m, bytes: pixels.len(), left: (w, image::Handle::from_rgba(w, h, pixels)), rest: None };
    }
    // The narrowest with both ends whole.
    let pixels = raster(plate, 2 * end + 1, height, radius, scale, m);
    let (row, side) = ((2 * (end + m) + 1) as usize * 4, (end + m) as usize * 4);
    let cut = |from: usize, to: usize| -> Vec<u8> { pixels.chunks_exact(row).flat_map(|r| &r[from..to]).copied().collect() };
    let handle = |w: u32, p: Vec<u8>| image::Handle::from_rgba(w, h, p);
    Pieces {
        margin: m,
        bytes: pixels.len(),
        left: (end + m, handle(end + m, cut(0, side))),
        rest: Some((handle(1, cut(side, side + 4)), end + m, handle(end + m, cut(side + 4, row)))),
    }
}

#[derive(PartialEq, Eq, Hash)]
struct Key {
    plate: Vec<u32>,
    /// The width only while it is a short plate's.
    width: u32,
    height: u32,
    radius: u64,
    scale: u64,
}

#[derive(Default)]
struct Cache {
    map: HashMap<Key, (Pieces, u64)>,
    tick: u64,
    bytes: usize,
    #[cfg(test)]
    made: usize,
}

/// The most plates kept, the least recently drawn going first: two tones of
/// a keyboard's every key, and to spare.
const CAP: usize = 160;

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
}

fn pieces(plate: &Plate, width: u32, height: u32, radius: f64, scale: f64) -> Pieces {
    let long = 2 * end(plate, radius, scale) + 2;
    let key = Key {
        plate: plate.bits(),
        width: width.min(long),
        height,
        radius: radius.to_bits(),
        scale: scale.to_bits(),
    };
    CACHE.with_borrow_mut(|c| {
        c.tick += 1;
        let tick = c.tick;
        if let Some((pieces, used)) = c.map.get_mut(&key) {
            *used = tick;
            return pieces.clone();
        }
        while c.map.len() >= CAP {
            let Some(oldest) = c.map.values().map(|(_, used)| *used).min() else { break };
            let bytes = &mut c.bytes;
            c.map.retain(|_, (p, used)| {
                let keep = *used != oldest;
                if !keep {
                    *bytes -= p.bytes;
                }
                keep
            });
        }
        let made = make(plate, width, height, radius, scale);
        c.bytes += made.bytes;
        #[cfg(test)]
        {
            c.made += 1;
        }
        log::trace!("smooth: a plate of {width} × {height} rasterized; {} kept, {} bytes", c.map.len() + 1, c.bytes);
        c.map.insert(key, (made.clone(), tick));
        made
    })
}

/// Forgets every plate rasterized: a surface that closes for long.
pub fn forget() {
    CACHE.with_borrow_mut(|c| {
        c.map = HashMap::new();
        c.bytes = 0;
    });
}

/// `v` physical pixels to a whole one, a half to the even one (as the
/// preview, and [`crate::frame::on_grid`]).
fn whole(v: f32) -> f32 {
    v.round_ties_even()
}

/// Draws `plate` at `bounds` with corners of `radius` (logical pixels), its
/// edges on whole physical pixels at `scale`, `opacity` opaque.
pub fn draw<R>(renderer: &mut R, bounds: Rectangle, radius: f32, plate: &Plate, scale: f32, opacity: f32)
where
    R: renderer::Renderer + image::Renderer<Handle = image::Handle>,
{
    let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let transformation = renderer.transformation();
    let window = bounds * transformation;
    let (x0, x1) = (whole(window.x * s), whole((window.x + window.width) * s));
    let (y0, y1) = (whole(window.y * s), whole((window.y + window.height) * s));
    if !(x1 > x0 && y1 > y0 && opacity > 0.0) {
        return;
    }
    let (width, height) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let radius = whole(radius * transformation.scale_factor() * s).min(width.min(height) as f32 / 2.0);
    let p = pieces(plate, width, height, f64::from(radius), f64::from(s));
    let m = p.margin as f32;
    in_window(renderer, transformation, |renderer| {
        let mut put = |handle: &image::Handle, x: f32, w: f32| {
            let at = Rectangle { x: x / s, y: (y0 - m) / s, width: w / s, height: (height as f32 + 2.0 * m) / s };
            let picture = image::Image::new(handle.clone())
                .filter_method(image::FilterMethod::Nearest)
                .opacity(opacity)
                .snap(true);
            renderer.draw_image(picture, at, at);
        };
        let (left, ref image) = p.left;
        put(image, x0 - m, left as f32);
        if let Some((column, right, image)) = &p.rest {
            let from = x0 - m + left as f32;
            let to = x1 + m - *right as f32;
            put(column, from, to - from);
            put(image, to, *right as f32);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relief::Lens;

    fn white(a: f32) -> Color {
        Color { a, ..Color::WHITE }
    }

    fn black(a: f32) -> Color {
        Color { a, ..Color::BLACK }
    }

    fn shadow(y: f32, blur: f32, a: f32) -> Shadow {
        Shadow { color: black(a), offset: Vector::new(0.0, y), blur_radius: blur }
    }

    /// The preview's light key.
    fn key() -> Plate {
        Plate::new(Relief {
            fill: [white(0.62), white(0.50), white(0.44)],
            mid: 0.55,
            ring: Color::TRANSPARENT,
            top: white(0.85),
            bottom: white(0.22),
            wire: Color::TRANSPARENT,
            shadows: [shadow(1.0, 1.5, 0.10), shadow(2.5, 6.0, 0.06)],
            lens: Some(Lens::raised(0.0)),
        })
    }

    fn pixel(p: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [p[i], p[i + 1], p[i + 2], p[i + 3]]
    }

    #[test]
    fn its_corner_is_fuller_than_a_circles_and_starts_sooner() {
        let s = Shape { width: 200.0, height: 200.0, radius: 50.0, offset: Vector::new(0.0, 0.0) };
        // Along the diagonal: the superellipse's own, not the circle's.
        let r = 50.0 * REACH;
        let d = r - r * 0.5f64.powf(1.0 / EXPONENT);
        assert!(s.at(d, d).0.abs() < 1e-6, "{}", s.at(d, d).0);
        let circle = 50.0 - 50.0 / std::f64::consts::SQRT_2;
        assert!(d < circle);
        // The sides are the plate's.
        assert!(s.at(0.0, 100.0).0.abs() < 1e-9 && s.at(100.0, 200.0).0.abs() < 1e-9);
        assert_eq!(s.at(1.0, 100.0).1, (-1.0, 0.0));
        assert_eq!(s.at(100.0, 199.0).1, (0.0, 1.0));
    }

    #[test]
    fn cut_in_three_it_is_the_whole_plate() {
        for plate in [key(), Plate { also: shadow(6.0, 18.0, 0.16), ..key() }] {
            let (w, h, r, s) = (320, 69, 16.0, 1.6);
            let p = make(&plate, w, h, r, s);
            let whole = raster(&plate, w, h, r, s, p.margin);
            let all = w + 2 * p.margin;
            let (column, right, end) = p.rest.expect("a wide one");
            let data = |h: &image::Handle| match h {
                image::Handle::Rgba { pixels, .. } => pixels.to_vec(),
                _ => panic!("not pixels"),
            };
            let (left, column, end) = (data(&p.left.1), data(&column), data(&end));
            for y in 0..h + 2 * p.margin {
                for x in 0..all {
                    let got = if x < p.left.0 {
                        pixel(&left, p.left.0, x, y)
                    } else if x >= all - right {
                        pixel(&end, right, x - (all - right), y)
                    } else {
                        pixel(&column, 1, 0, y)
                    };
                    let want = pixel(&whole, all, x, y);
                    assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1), "{x},{y}: {got:?} {want:?}");
                }
            }
        }
    }

    /// A key against the approved preview's own sprite (`gera.py`,
    /// `light-key-56x69r16.png`), at a few pixels.
    #[test]
    fn it_is_the_previews_sprite() {
        let mut plate = key();
        plate.relief.fill = plate.relief.fill.map(|c| crate::palette::atop(c, crate::palette::LIGHT_VEIL));
        let m = 12;
        let p = raster(&plate, 56, 69, 16.0, 1.6, m);
        for (x, y, want) in PREVIEW {
            let got = pixel(&p, 56 + 2 * m, *x, *y);
            assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(*b) <= 3), "{x},{y}: {got:?} {want:?}");
        }
    }

    const PREVIEW: &[(u32, u32, [u8; 4])] = &[
        (40, 46, [254, 254, 254, 151]),
        (12, 46, [255, 255, 255, 234]),
        (13, 46, [254, 254, 254, 170]),
        (40, 12, [255, 255, 255, 252]),
        (40, 13, [254, 254, 254, 188]),
        (16, 16, [255, 255, 255, 239]),
        (17, 15, [255, 255, 255, 234]),
        (18, 18, [254, 254, 254, 171]),
        (40, 80, [255, 255, 255, 216]),
        (40, 81, [0, 0, 0, 31]),
        (40, 84, [0, 0, 0, 10]),
        (67, 46, [255, 255, 255, 211]),
        (63, 16, [254, 254, 254, 211]),
        (25, 13, [255, 255, 255, 208]),
        (20, 78, [254, 254, 254, 176]),
    ];

    #[test]
    fn outside_it_is_never_darker_than_the_ceiling() {
        let mut plate = key();
        plate.relief.wire = black(0.5);
        plate.also = shadow(6.0, 18.0, 0.4);
        plate.ceiling = 0.2;
        let p = raster(&plate, 56, 69, 16.0, 1.6, 30);
        // Under the middle of the plate, just outside.
        assert_eq!(pixel(&p, 116, 58, 30 + 69)[3], 51);
        assert_eq!(pixel(&p, 116, 58, 0)[3], 0);
    }

    #[test]
    fn a_wide_plate_shares_its_ends_and_nothing_is_made_twice() {
        forget();
        let made = || CACHE.with_borrow(|c| c.made);
        let before = made();
        for w in [300, 320, 500] {
            let _ = pieces(&key(), w, 69, 16.0, 1.6);
        }
        assert_eq!(made() - before, 1);
        let _ = pieces(&key(), 56, 69, 16.0, 1.6);
        let _ = pieces(&key(), 57, 69, 16.0, 1.6);
        let _ = pieces(&key(), 57, 69, 16.0, 1.6);
        assert_eq!(made() - before, 3);
        for h in 0..CAP as u32 + 20 {
            let _ = pieces(&key(), 56, 40 + h, 8.0, 1.0);
        }
        assert!(CACHE.with_borrow(|c| c.map.len()) <= CAP);
        forget();
        assert_eq!(CACHE.with_borrow(|c| (c.map.len(), c.bytes)), (0, 0));
    }
}
