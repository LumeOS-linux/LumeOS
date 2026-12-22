//! The Dock's icons as bitmaps of the very pixels they are drawn on (F57d).
//!
//! A source is decoded once per app and drawn again at every whole size the
//! magnifier shows it at, so the GPU never resamples an icon: no dark halo
//! from straight alpha filtered against transparent black, no noise from a
//! 256 px PNG read at every third pixel, and a square of the same pixels on
//! both sides in every frame of the spring.
//!
//! A theme's icon (SVG or PNG) is masked to the same squircle as ours: its
//! body (alpha of a half and more, never the drop shadow some themes paint
//! around it) reduced by area, in premultiplied alpha, to four times the side;
//! the superellipse sampled 4 × 4 per pixel; and the rim the launchpad, the
//! Settings and our own icons have, drawn as a vector over it, only where the
//! icon is. Whether a light plate backs it is decided once for the icon, at
//! no size in particular (R-F57d B1): an icon with no ground of its own (a
//! logo, a glyph) gets the whole squircle of it, as on the launchpad; one that
//! is its own ground (a macOS squircle, a round orb) gets none, so nothing
//! light sprouts in a corner as it grows under the magnifier.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use ::image::imageops::{self, FilterType};
use ::image::{ImageBuffer, Rgba};
use resvg::{tiny_skia, usvg};

/// The squircle's superellipse exponent: `M 50 0 C 87 0 100 13 100 50 ...`.
const P: f32 = 2.7542;
/// Samples per pixel along each side of the silhouette.
const SS: u32 = 4;
/// What an icon with no ground of its own is backed with, the whole squircle of it.
const PLATE: [f32; 3] = [242.0 / 255.0, 245.0 / 255.0, 250.0 / 255.0];
/// An icon is its own ground when no more than this share of the squircle's
/// core is transparent in it: an orb, a macOS squircle or a hexagon have
/// none there (0 to 0.3 %), a logo on nothing has plenty (2.7 % and up).
const PLATE_SHARE: f32 = 0.015;
/// The squircle's core: the same curve, this share of its size. What a round
/// or rounded icon leaves clear is all outside it.
const PLATE_CORE: f32 = 0.85;
/// The side the share is measured at: one size for every size it is drawn at.
const PLATE_PROBE: u32 = 128;
/// The rim of `lume_icons`' own icons and the Settings' squircles, the same path and stroke.
const RIM: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="M 50 1 C 86.5 1 99 13.5 99 50 C 99 86.5 86.5 99 50 99 C 13.5 99 1 86.5 1 50 C 1 13.5 13.5 1 50 1 Z" fill="none" stroke="#ffffff" stroke-opacity="0.18" stroke-width="1.4"/></svg>"##;

/// Premultiplied RGBA, 0..1.
type Pre = ImageBuffer<Rgba<f32>, Vec<f32>>;

/// The rim, parsed once (R-F57d M3).
static RIM_TREE: LazyLock<Option<usvg::Tree>> =
    LazyLock::new(|| usvg::Tree::from_data(RIM.as_bytes(), &usvg::Options::default()).ok());

/// An icon, decoded once, to be drawn at any size.
pub(super) enum Source {
    /// One of ours: a vector drawing that already is the squircle, rim and all.
    Own(usvg::Tree),
    /// A theme's: the square around its body, to be masked to the squircle,
    /// and whether it is backed with the plate ([`needs_plate`]).
    Masked(Pre, bool),
    /// A place's (Downloads, Trash): the drawing alone, its margin cut away.
    Loose(Pre),
}

impl Source {
    /// One of `lume_icons`' drawings.
    pub(super) fn own(bytes: &[u8]) -> Option<Source> {
        usvg::Tree::from_data(bytes, &usvg::Options::default()).ok().map(Source::Own)
    }

    /// A theme's icon file, for sizes up to `max_px`: masked, or `loose` for a place.
    pub(super) fn file(path: &Path, loose: bool, max_px: u32) -> Option<Source> {
        let pre = decode(path, max_px)?;
        Some(if loose {
            Source::Loose(loose_crop(&pre)?)
        } else {
            let body = body_square(&pre);
            let plated = needs_plate(&body);
            Source::Masked(body, plated)
        })
    }

    /// The icon `px` a side, straight RGBA.
    pub(super) fn draw(&self, px: u32) -> Option<Vec<u8>> {
        if px == 0 {
            return None;
        }
        match self {
            Source::Own(tree) => {
                let mut pm = tiny_skia::Pixmap::new(px, px)?;
                let size = tree.size();
                let k = px as f32 / size.width().max(size.height());
                let (x, y) = ((px as f32 - size.width() * k) / 2.0, (px as f32 - size.height() * k) / 2.0);
                resvg::render(tree, tiny_skia::Transform::from_translate(x, y).pre_scale(k, k), &mut pm.as_mut());
                Some(straight(&pm))
            }
            Source::Masked(body, plated) => Some(masked(body, *plated, px)),
            Source::Loose(part) => Some(loose(part, px)),
        }
    }
}

/// A PNG as large as the theme has it: its 512 px sibling over the 256 px one.
pub(super) fn largest_sibling(path: &Path) -> PathBuf {
    let Some(dir) = path.iter().position(|c| {
        c.to_str().and_then(|s| s.split_once('x')).is_some_and(|(w, h)| {
            w == h && w.parse::<u32>().is_ok()
        })
    }) else {
        return path.to_path_buf();
    };
    let parts: Vec<_> = path.iter().collect();
    let have: u32 = parts[dir].to_str().and_then(|s| s.split_once('x')).and_then(|(w, _)| w.parse().ok()).unwrap_or(0);
    for side in [1024u32, 512] {
        if side <= have {
            break;
        }
        let mut p = PathBuf::new();
        for (i, c) in parts.iter().enumerate() {
            if i == dir { p.push(format!("{side}x{side}")) } else { p.push(c) }
        }
        if p.is_file() {
            return p;
        }
    }
    path.to_path_buf()
}

/// A file as premultiplied RGBA; an SVG drawn large enough for `max_px`
/// with SS samples a side after its margin is gone.
fn decode(path: &Path, max_px: u32) -> Option<Pre> {
    if path.extension().is_some_and(|e| e == "svg" || e == "svgz") {
        let data = std::fs::read(path).ok()?;
        let tree = usvg::Tree::from_data(&data, &usvg::Options::default()).ok()?;
        let size = tree.size();
        let side = (2 * SS * max_px).clamp(256, 2048) as f32;
        let k = side / size.width().max(size.height());
        let mut pm =
            tiny_skia::Pixmap::new((size.width() * k).ceil() as u32, (size.height() * k).ceil() as u32)?;
        resvg::render(&tree, tiny_skia::Transform::from_scale(k, k), &mut pm.as_mut());
        let (w, h) = (pm.width(), pm.height());
        let raw = pm.data().iter().map(|&v| v as f32 / 255.0).collect();
        return Pre::from_raw(w, h, raw);
    }
    let img = ::image::open(largest_sibling(path)).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    let mut raw = Vec::with_capacity((w * h * 4) as usize);
    for p in img.pixels() {
        let a = p[3] as f32 / 255.0;
        raw.extend_from_slice(&[p[0] as f32 / 255.0 * a, p[1] as f32 / 255.0 * a, p[2] as f32 / 255.0 * a, a]);
    }
    Pre::from_raw(w, h, raw)
}

/// The box of the pixels whose alpha is over `min`.
fn bbox(img: &Pre, min: f32) -> Option<(u32, u32, u32, u32)> {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, p) in img.enumerate_pixels() {
        if p[3] > min {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
    }
    (x0 <= x1 && y0 <= y1).then_some((x0, y0, x1, y1))
}

/// The square the squircle is cut from: around the icon's body (alpha of a
/// half and more, not the shadow under it), a little inside it so its own
/// rounded corners fall outside (`squircle_mask_rgba`'s 1.06).
fn body_square(img: &Pre) -> Pre {
    let (w, h) = img.dimensions();
    let (x0, y0, x1, y1) = bbox(img, 127.0 / 255.0).or_else(|| bbox(img, 12.0 / 255.0)).unwrap_or((0, 0, w - 1, h - 1));
    let (bw, bh) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
    let half = bw.max(bh) / 1.06 / 2.0;
    let (cx, cy) = (x0 as f32 + bw / 2.0, y0 as f32 + bh / 2.0);
    let side = (2.0 * half).round().max(1.0) as u32;
    let (sx, sy) = ((cx - side as f32 / 2.0).round() as i64, (cy - side as f32 / 2.0).round() as i64);
    let mut out = Pre::new(side, side);
    for (x, y, p) in out.enumerate_pixels_mut() {
        let (ix, iy) = (sx + x as i64, sy + y as i64);
        if ix >= 0 && iy >= 0 && (ix as u32) < w && (iy as u32) < h {
            *p = *img.get_pixel(ix as u32, iy as u32);
        }
    }
    out
}

/// A place's drawing without its transparent margin (alpha over 12, as `fit_loose`).
fn loose_crop(img: &Pre) -> Option<Pre> {
    let (x0, y0, x1, y1) = bbox(img, 12.0 / 255.0)?;
    Some(imageops::crop_imm(img, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image())
}

/// The squircle's samples, `n` a side: |u|^P at each one's centre along a
/// side; a sample is inside where two of them add to 1 or less.
fn squircle_pow(n: u32) -> Vec<f32> {
    (0..n).map(|i| (((i as f32 + 0.5) / n as f32) * 2.0 - 1.0).abs().powf(P)).collect()
}

/// Whether `body` has no ground of its own: more than [`PLATE_SHARE`] of the
/// squircle's core ([`PLATE_CORE`]) transparent (alpha under a half),
/// measured at [`PLATE_PROBE`] whatever size it is drawn at, so the answer
/// is the same at all of them.
pub(super) fn needs_plate(body: &Pre) -> bool {
    let n = PLATE_PROBE;
    let probe = imageops::resize(body, n, n, FilterType::Triangle);
    let pow: Vec<f32> = squircle_pow(n).into_iter().map(|v| v / PLATE_CORE.powf(P)).collect();
    let (mut inside, mut clear) = (0u32, 0u32);
    for (x, y, p) in probe.enumerate_pixels() {
        if pow[x as usize] + pow[y as usize] <= 1.0 {
            inside += 1;
            clear += u32::from(p[3] < 0.5);
        }
    }
    inside > 0 && clear as f32 > PLATE_SHARE * inside as f32
}

/// `body` masked to the squircle, `px` a side: backed with the plate all over
/// it if `plated`, and the rim over it where the icon is.
fn masked(body: &Pre, plated: bool, px: u32) -> Vec<u8> {
    masked_rim(body, plated, px, true)
}

/// [`masked`], the rim over it or not.
fn masked_rim(body: &Pre, plated: bool, px: u32, with_rim: bool) -> Vec<u8> {
    let n = px * SS;
    let big = imageops::resize(body, n, n, FilterType::Triangle);
    let pow = squircle_pow(n);
    let mut acc = vec![[0.0f32; 4]; (px * px) as usize];
    for y in 0..n {
        let row = &mut acc[((y / SS) * px) as usize..((y / SS + 1) * px) as usize];
        for x in 0..n {
            if pow[x as usize] + pow[y as usize] > 1.0 {
                continue;
            }
            let s = big.get_pixel(x, y).0;
            let o = &mut row[(x / SS) as usize];
            if plated {
                let back = 1.0 - s[3];
                o[0] += s[0] + PLATE[0] * back;
                o[1] += s[1] + PLATE[1] * back;
                o[2] += s[2] + PLATE[2] * back;
                o[3] += 1.0;
            } else {
                o[0] += s[0];
                o[1] += s[1];
                o[2] += s[2];
                o[3] += s[3];
            }
        }
    }
    let k = 1.0 / (SS * SS) as f32;
    let mut out: Vec<[f32; 4]> = acc.into_iter().map(|p| p.map(|c| c * k)).collect();
    if let Some(rim) = rim(px).filter(|_| with_rim) {
        for (o, r) in out.iter_mut().zip(rim.pixels()) {
            // Only where the icon is: never a rim floating past an orb's edge.
            let cover = o[3].clamp(0.0, 1.0);
            let ra = r.alpha() as f32 / 255.0 * cover;
            let rc = [r.red() as f32, r.green() as f32, r.blue() as f32].map(|c| c / 255.0 * cover);
            o[0] = rc[0] + o[0] * (1.0 - ra);
            o[1] = rc[1] + o[1] * (1.0 - ra);
            o[2] = rc[2] + o[2] * (1.0 - ra);
            o[3] += ra * (1.0 - o[3]);
        }
    }
    out.into_iter().flat_map(demultiply).collect()
}

/// A place's drawing fitted along its longer side into `px`, in the middle.
fn loose(part: &Pre, px: u32) -> Vec<u8> {
    let (bw, bh) = part.dimensions();
    let k = px as f32 / bw.max(bh) as f32;
    let (tw, th) = (((bw as f32 * k).round() as u32).clamp(1, px), ((bh as f32 * k).round() as u32).clamp(1, px));
    let scaled = imageops::resize(part, tw, th, FilterType::Triangle);
    let mut out = Pre::new(px, px);
    imageops::replace(&mut out, &scaled, i64::from((px - tw) / 2), i64::from((px - th) / 2));
    out.pixels().flat_map(|p| demultiply(p.0)).collect()
}

/// The rim, `px` a side.
fn rim(px: u32) -> Option<tiny_skia::Pixmap> {
    let tree = RIM_TREE.as_ref()?;
    let mut pm = tiny_skia::Pixmap::new(px, px)?;
    let k = px as f32 / 100.0;
    resvg::render(tree, tiny_skia::Transform::from_scale(k, k), &mut pm.as_mut());
    Some(pm)
}

fn demultiply(p: [f32; 4]) -> [u8; 4] {
    let a = p[3].clamp(0.0, 1.0);
    if a <= 1e-6 {
        return [0; 4];
    }
    let c = |v: f32| ((v / a).clamp(0.0, 1.0) * 255.0).round() as u8;
    [c(p[0]), c(p[1]), c(p[2]), (a * 255.0).round() as u8]
}

fn straight(pm: &tiny_skia::Pixmap) -> Vec<u8> {
    pm.pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A theme's PNG as `masked` gets it: a body of `body` a side, in the
    /// middle of `side`, opaque `color`, with a half-transparent light
    /// shadow of `shadow` pixels around it.
    fn shadowed(side: u32, body: u32, shadow: u32, color: [f32; 3]) -> Pre {
        let lo = (side - body) / 2;
        Pre::from_fn(side, side, |x, y| {
            let inside = |m: u32| x + m >= lo && x < lo + body + m && y + m >= lo && y < lo + body + m;
            if inside(0) {
                Rgba([color[0], color[1], color[2], 1.0])
            } else if inside(shadow) {
                Rgba([0.3 * 0.9, 0.3 * 0.9, 0.3 * 0.9, 0.3])
            } else {
                Rgba([0.0; 4])
            }
        })
    }

    #[test]
    fn the_body_not_its_shadow_fills_the_squircle() {
        let src = shadowed(256, 200, 20, [0.1, 0.5, 0.9]);
        let body = body_square(&src);
        // The body's side less the 1.06 trim; the shadow left out.
        assert_eq!(body.width(), (200.0f32 / 1.06).round() as u32);
        let px = 57;
        assert!(!needs_plate(&body));
        let out = masked(&body, false, px);
        let at = |x: u32, y: u32| &out[((y * px + x) * 4) as usize..((y * px + x) * 4 + 4) as usize];
        // Middle of an edge: the body's own colour right to the edge, no plate, no shadow.
        for y in [1, px / 2, px - 2] {
            let p = at(px / 2, y);
            assert!(p[2] > 180 && p[0] < 80, "edge at y {y} is the body's blue, not a light fringe: {p:?}");
        }
        // Outer corners transparent, the middle opaque.
        assert_eq!(at(0, 0)[3], 0);
        assert_eq!(at(px / 2, px / 2)[3], 255);
    }

    /// Whether a pixel's centre is inside the squircle, `margin` in from its edge.
    fn well_inside(px: u32, x: u32, y: u32, margin: f32) -> bool {
        let u = |i: u32| (((i as f32 + 0.5) / px as f32) * 2.0 - 1.0).abs();
        let k = 1.0 + 2.0 * margin / px as f32;
        (u(x) * k).powf(P) + (u(y) * k).powf(P) <= 1.0
    }

    /// A logo with no ground of its own (R-F57d B1): the plate backs the
    /// whole squircle at every size the magnifier draws it at, never a step
    /// a little inside its edge, nor corners that come and go.
    #[test]
    fn a_logo_with_no_ground_is_backed_all_over_at_every_size() {
        // An irregular glyph on nothing: a bar and a blob.
        let src = Pre::from_fn(256, 256, |x, y| {
            let (dx, dy) = (x as f32 + 0.5 - 150.0, y as f32 + 0.5 - 170.0);
            let bar = (40..220).contains(&x) && (60..100).contains(&y);
            let blob = dx * dx + dy * dy <= 45.0 * 45.0;
            if bar || blob { Rgba([0.8, 0.1, 0.1, 1.0]) } else { Rgba([0.0; 4]) }
        });
        let body = body_square(&src);
        assert!(needs_plate(&body));
        for px in 30..=130 {
            let out = masked(&body, true, px);
            for y in 0..px {
                for x in 0..px {
                    let a = out[((y * px + x) * 4 + 3) as usize];
                    if well_inside(px, x, y, 1.0) {
                        assert_eq!(a, 255, "the plate at ({x}, {y}) of {px}");
                    }
                    if !well_inside(px, x, y, -1.0) {
                        assert_eq!(a, 0, "nothing past the squircle at ({x}, {y}) of {px}");
                    }
                }
            }
        }
    }

    /// A round orb (Dive) is its own ground: no plate in the corners it
    /// leaves and no rim floating past it, at every size (R-F57d B1).
    #[test]
    fn a_round_orb_has_no_plate_nor_rim_past_it_at_any_size() {
        let src = Pre::from_fn(256, 256, |x, y| {
            let (dx, dy) = (x as f32 + 0.5 - 128.0, y as f32 + 0.5 - 128.0);
            if dx * dx + dy * dy <= 100.0 * 100.0 { Rgba([0.1, 0.2, 0.6, 1.0]) } else { Rgba([0.0; 4]) }
        });
        let body = body_square(&src);
        assert!(!needs_plate(&body), "an orb is its own ground");
        // Nor one a little out of round, as the Dive's (5 % of the squircle clear in its corners).
        let squarish = Pre::from_fn(256, 256, |x, y| {
            let (dx, dy) = ((x as f32 + 0.5 - 128.0).abs() / 100.0, (y as f32 + 0.5 - 128.0).abs() / 100.0);
            if dx.powf(2.3) + dy.powf(2.3) <= 1.0 { Rgba([0.1, 0.2, 0.6, 1.0]) } else { Rgba([0.0; 4]) }
        });
        assert!(!needs_plate(&body_square(&squarish)));
        for px in 30..=130 {
            let out = masked(&body, false, px);
            let bare = masked_rim(&body, false, px, false);
            // The orb's radius once the body square is trimmed by 1.06.
            let r = px as f32 / 2.0 * 200.0 / body.width() as f32;
            let c = px as f32 / 2.0;
            for y in 0..px {
                for x in 0..px {
                    let i = ((y * px + x) * 4 + 3) as usize;
                    let (a, cover) = (out[i] as f32, bare[i] as f32 / 255.0);
                    // The rim only where the orb is, and by no more than its
                    // 0.18 of what it covers: a floating one would be 46 on nothing.
                    assert!(a <= 255.0 * (cover + 0.18 * cover * (1.0 - cover)) + 2.0, "rim past the orb at ({x}, {y}) of {px}: {a} over {cover}");
                    let (dx, dy) = (x as f32 + 0.5 - c, y as f32 + 0.5 - c);
                    if (dx * dx + dy * dy).sqrt() > r + 2.0 {
                        assert_eq!(a, 0.0, "no plate past the orb at ({x}, {y}) of {px}");
                    }
                }
            }
        }
    }

    /// A macOS squircle is its own ground: no plate, the same at every size.
    #[test]
    fn a_squircle_of_its_own_is_never_plated() {
        assert!(!needs_plate(&body_square(&shadowed(256, 200, 20, [0.1, 0.5, 0.9]))));
        assert!(!needs_plate(&body_square(&shadowed(1024, 824, 60, [0.9, 0.9, 0.9]))));
    }

    #[test]
    fn the_rim_is_drawn_over_the_edge() {
        let src = shadowed(128, 128, 0, [0.0, 0.0, 0.0]);
        let px = 72;
        let out = masked(&body_square(&src), false, px);
        // Black to the edge, but the rim's white lifts the pixels along it.
        let edge = ((px / 2 * px + 1) * 4) as usize;
        let mid = ((px / 2 * px + px / 2) * 4) as usize;
        assert_eq!(out[mid], 0);
        assert!(out[edge] > 10, "the rim lightens the edge: {}", out[edge]);
    }

    #[test]
    fn every_size_is_its_own_pixels() {
        let src = Source::Masked(body_square(&shadowed(256, 220, 0, [0.5, 0.5, 0.5])), false);
        for px in 30..=96 {
            assert_eq!(src.draw(px).map(|v| v.len()), Some((px * px * 4) as usize));
        }
        let own = Source::own(lume_ui::lume_icons::svg_for_class("org.lumeos.Settings").unwrap()).unwrap();
        assert_eq!(own.draw(57).map(|v| v.len()), Some(57 * 57 * 4));
    }

    /// A place's drawing loses its margin and fills the icon along its
    /// longer side, in the middle, with no plate behind it.
    #[test]
    fn a_loose_drawing_fills_the_icon_without_a_plate() {
        let src = Pre::from_fn(100, 100, |x, y| {
            if (10..90).contains(&x) && (30..60).contains(&y) { Rgba([0.8, 0.5, 0.15, 1.0]) } else { Rgba([0.0; 4]) }
        });
        let out = Source::Loose(loose_crop(&src).unwrap()).draw(40).unwrap();
        let a = |x: usize, y: usize| out[(y * 40 + x) * 4 + 3];
        assert_eq!(out.len(), 40 * 40 * 4);
        assert!(a(0, 20) >= 254 && a(39, 20) >= 254, "the long side reaches the edge");
        assert_eq!(a(20, 0), 0, "no plate above it");
        assert_eq!(a(20, 39), 0, "nor below");
        assert_eq!(a(20, 20), 255);
    }

    #[test]
    fn the_largest_png_the_theme_has() {
        let dir = std::env::temp_dir().join(format!("f57d-sib-{}", std::process::id()));
        let small = dir.join("hicolor/256x256/apps/x.png");
        let big = dir.join("hicolor/512x512/apps/x.png");
        std::fs::create_dir_all(small.parent().unwrap()).unwrap();
        std::fs::write(&small, b"").unwrap();
        assert_eq!(largest_sibling(&small), small);
        std::fs::create_dir_all(big.parent().unwrap()).unwrap();
        std::fs::write(&big, b"").unwrap();
        assert_eq!(largest_sibling(&small), big);
        assert_eq!(largest_sibling(&big), big);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
