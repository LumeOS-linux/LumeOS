use crate::core::svg;
use crate::core::{Color, Size};
use crate::image::atlas::{self, Atlas};
use crate::image::cache::{Sizes, Stamp};

use resvg::tiny_skia;
use resvg::usvg;
use rustc_hash::FxHashMap;
use std::fs;
use std::panic;
use std::sync::{Arc, LazyLock};

/// Entry in cache corresponding to an svg handle
pub enum Svg {
    /// Parsed svg
    Loaded(usvg::Tree),
    /// Svg not found or failed to parse
    NotFound,
}

impl Svg {
    /// Viewport width and height
    pub fn viewport_dimensions(&self) -> Size<u32> {
        match self {
            Svg::Loaded(tree) => {
                let size = tree.size();

                Size::new(size.width() as u32, size.height() as u32)
            }
            Svg::NotFound => Size::new(1, 1),
        }
    }
}

#[derive(Debug)]
struct SvgEntry {
    svg: Svg,
    last_used: Stamp,
}

#[derive(Debug)]
struct RasterizedEntry {
    entry: atlas::Entry,
    last_used: Stamp,
}

/// Caches svg vector and raster data
#[derive(Debug, Default)]
pub struct Cache {
    svgs: FxHashMap<u64, SvgEntry>,
    rasterized: FxHashMap<(u64, u32, u32, ColorFilter), RasterizedEntry>,
    sizes: Sizes<(u64, ColorFilter)>,
}

type ColorFilter = Option<[u8; 4]>;

impl Cache {
    /// Load svg
    pub fn load(&mut self, handle: &svg::Handle, now: Stamp) -> &Svg {
        if self.svgs.contains_key(&handle.id()) {
            let entry = self.svgs.get_mut(&handle.id()).unwrap();
            entry.last_used = now;
            return &entry.svg;
        }

        let svg = match handle.data() {
            svg::Data::Path(path) => fs::read_to_string(path)
                .ok()
                .and_then(|contents| {
                    usvg::Tree::from_str(
                        &contents,
                        &options(contents.as_bytes()),
                    )
                    .ok()
                })
                .map(Svg::Loaded)
                .unwrap_or(Svg::NotFound),
            svg::Data::Bytes(bytes) => {
                match usvg::Tree::from_data(bytes, &options(bytes)) {
                    Ok(tree) => Svg::Loaded(tree),
                    Err(_) => Svg::NotFound,
                }
            }
        };

        let _ = self.svgs.insert(
            handle.id(),
            SvgEntry {
                svg,
                last_used: now,
            },
        );
        &self.svgs.get(&handle.id()).unwrap().svg
    }

    /// Counts an svg as drawn, without drawing it.
    pub fn keep(
        &mut self,
        handle: &svg::Handle,
        color: Option<Color>,
        size: Size,
        scale: f32,
        now: Stamp,
    ) {
        if let Some(entry) = self.svgs.get_mut(&handle.id()) {
            entry.last_used = now;
        }

        if let Some(entry) = self.rasterized.get_mut(&(
            handle.id(),
            pixels(size.width, scale),
            pixels(size.height, scale),
            color.map(tint),
        )) {
            entry.last_used = now;
        }
    }

    /// Load svg and upload raster data. Returns whether it is of the very
    /// size asked for, too.
    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        belt: &mut wgpu::util::StagingBelt,
        handle: &svg::Handle,
        color: Option<Color>,
        size: Size,
        scale: f32,
        atlas: &mut Atlas,
        now: Stamp,
        frame: u64,
        rests: bool,
    ) -> Option<(&atlas::Entry, bool)> {
        let id = handle.id();

        let (mut width, mut height) =
            (pixels(size.width, scale), pixels(size.height, scale));

        let color = color.map(tint);
        let mut exact = rests;

        if !rests && width > 0 && height > 0 {
            (width, height) =
                match self.sizes.on_the_way((id, color), (width, height)) {
                    Ok(size) | Err(size) => size,
                };
        }

        let mut key = (id, width, height, color);

        if rests
            && !self.rasterized.contains_key(&key)
            && let Some((width, height)) =
                self.sizes.stand_in((id, color), (width, height), frame)
        {
            key = (id, width, height, color);
            exact = false;
        }

        // TODO: Optimize!
        // We currently rerasterize the SVG when its size changes. This is slow
        // as heck. A GPU rasterizer like `pathfinder` may perform better.
        // It would be cool to be able to smooth resize the `svg` example.
        if self.rasterized.contains_key(&key) {
            if let Some(svg_entry) = self.svgs.get_mut(&id) {
                svg_entry.last_used = now;
            }

            let entry = self.rasterized.get_mut(&key).unwrap();
            entry.last_used = now;

            return Some((&entry.entry, exact));
        }

        match self.load(handle, now) {
            Svg::Loaded(tree) => {
                if width == 0 || height == 0 {
                    return None;
                }

                // TODO: Optimize!
                // We currently rerasterize the SVG when its size changes. This is slow
                // as heck. A GPU rasterizer like `pathfinder` may perform better.
                // It would be cool to be able to smooth resize the `svg` example.
                let mut img = tiny_skia::Pixmap::new(width, height)?;

                // Each axis on its own: the pixels already have the shape the
                // widget fitted, give or take the rounding to whole ones.
                let tree_size = tree.size();
                let transform = tiny_skia::Transform::from_scale(
                    width as f32 / tree_size.width(),
                    height as f32 / tree_size.height(),
                );

                // SVG rendering can panic on malformed or complex vectors.
                // We catch panics to prevent crashes and continue gracefully.
                let render =
                    panic::catch_unwind(panic::AssertUnwindSafe(|| {
                        resvg::render(tree, transform, &mut img.as_mut());
                    }));

                if let Err(error) = render {
                    log::warn!(
                        "SVG rendering for {handle:?} panicked: {error:?}"
                    );
                }

                let mut rgba = img.take();

                if let Some(color) = color {
                    rgba.chunks_exact_mut(4).for_each(|rgba| {
                        if rgba[3] > 0 {
                            rgba[0] = color[0];
                            rgba[1] = color[1];
                            rgba[2] = color[2];
                        }
                    });
                } else {
                    unpremultiply(&mut rgba);
                }

                let allocation = atlas
                    .upload(device, encoder, belt, width, height, &rgba)?;

                log::debug!("allocating {id} {width}x{height}");

                let _ = self.rasterized.insert(
                    key,
                    RasterizedEntry {
                        entry: allocation,
                        last_used: now,
                    },
                );
                self.sizes.add((id, color), (width, height));

                self.rasterized.get(&key).map(|entry| (&entry.entry, rests))
            }
            Svg::NotFound => None,
        }
    }

    /// Evict expired SVG and rasterized atlas entries
    pub fn trim(&mut self, atlas: &mut Atlas, now: Stamp) {
        let sizes = &mut self.sizes;

        self.svgs
            .retain(|_, entry| !entry.last_used.is_expired(now));
        self.rasterized.retain(|(id, width, height, color), entry| {
            let retain = !entry.last_used.is_expired(now);

            if !retain {
                atlas.remove(&entry.entry);
                sizes.remove((*id, *color), (*width, *height));
            }

            retain
        });

        sizes.sweep();
    }
}

/// lume: the color an svg is rasterized in. Its alpha never reaches the pixels
/// (the opacity fades them, when drawn), so it must not name another raster: a
/// fading icon was rasterized and uploaded anew on every frame of its fade.
fn tint(color: Color) -> [u8; 4] {
    let [r, g, b, _] = color.into_rgba8();
    [r, g, b, u8::MAX]
}

impl std::fmt::Debug for Svg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Svg::Loaded(_) => write!(f, "Svg::Loaded"),
            Svg::NotFound => write!(f, "Svg::NotFound"),
        }
    }
}

/// The system's fonts, read once and only for an SVG that writes text: it
/// opens every font file of the machine (tens of milliseconds), and was done
/// by each window at its first icon.
// TODO: Reuse `cosmic-text` font database
static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut fontdb = usvg::fontdb::Database::new();
    fontdb.load_system_fonts();

    Arc::new(fontdb)
});

fn options(svg: &[u8]) -> usvg::Options<'static> {
    if has_text(svg) {
        usvg::Options {
            fontdb: FONTS.clone(),
            ..usvg::Options::default()
        }
    } else {
        usvg::Options::default()
    }
}

/// Whether it may hold a `text` element, with a namespace prefix or not.
/// A compressed one cannot be told, so it counts as having one; so does one
/// that brings another document in (`image`).
fn has_text(svg: &[u8]) -> bool {
    let has = |word: &[u8]| svg.windows(word.len()).any(|w| w == word);

    svg.starts_with(&[0x1f, 0x8b])
        || has(b"<text")
        || has(b":text")
        || has(b"svg+xml")
        || has(b".svg")
}

/// A length in whole pixels, at least what it covers. The sliver left by
/// dividing and multiplying by the scale does not count as one more.
pub(super) fn pixels(length: f32, scale: f32) -> u32 {
    (scale * length - 0.01).ceil().max(0.0) as u32
}

/// resvg fills the pixmap premultiplied; the atlas holds straight alpha (the
/// image pipeline blends with `SrcAlpha`, as raster images are decoded).
/// Uploaded as is, a coloured icon's antialiased edge was darkened twice: a
/// white edge at half coverage (128, 128, 128, 128) came out grey, a dark
/// fringe round every full-colour SVG. A tinted SVG has its colour put back
/// whole and needs none of this.
fn unpremultiply(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = u32::from(px[3]);
        if a > 0 && a < 255 {
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_svg_with_text_needs_the_fonts() {
        assert!(!has_text(b"<svg><path d=\"M0 0\"/></svg>"));
        assert!(has_text(b"<svg><g><text x=\"1\">a</text></g></svg>"));
        assert!(has_text(b"<svg:svg><svg:text>a</svg:text></svg:svg>"));
        assert!(has_text(&[0x1f, 0x8b, 8, 0]));
    }

    /// A white disc on a transparent ground: its edge pixels are white at
    /// partial alpha once straight, grey before.
    #[test]
    fn edge_of_a_white_svg_stays_white() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><circle cx="8" cy="8" r="6.3" fill="#fff"/></svg>"##;
        let tree =
            usvg::Tree::from_str(svg, &usvg::Options::default()).unwrap();
        let mut img = tiny_skia::Pixmap::new(16, 16).unwrap();
        resvg::render(
            &tree,
            tiny_skia::Transform::default(),
            &mut img.as_mut(),
        );
        let mut rgba = img.take();

        let edge = rgba
            .chunks_exact(4)
            .position(|px| px[3] > 40 && px[3] < 215)
            .expect("an antialiased edge pixel");
        let before =
            <[u8; 4]>::try_from(&rgba[edge * 4..edge * 4 + 4]).unwrap();
        assert!(
            before[0] < 230,
            "resvg's pixel is premultiplied: {before:?}"
        );

        unpremultiply(&mut rgba);
        let after = &rgba[edge * 4..edge * 4 + 4];
        assert_eq!(after, &[255, 255, 255, before[3]]);
    }

    #[test]
    fn opaque_and_clear_pixels_are_kept() {
        let mut rgba = vec![10, 20, 30, 255, 0, 0, 0, 0, 64, 32, 0, 128];
        unpremultiply(&mut rgba);
        assert_eq!(rgba, vec![10, 20, 30, 255, 0, 0, 0, 0, 128, 64, 0, 128]);
    }
}
