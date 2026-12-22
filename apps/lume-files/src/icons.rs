// SPDX-License-Identifier: GPL-3.0-only
//! The items' icons as Nautilus draws them: the icon GTK would pick from the
//! theme (the logical size at the integer scale above the display's), with
//! Nautilus's `drop-shadow(0 1px 1px rgb(0 0 0 / 30%))` composed under it
//! once per icon and size, so drawing a row stays one image. Thumbnails get
//! Nautilus's 2 px corners, edge and shadow.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use cosmic::iced::{Background, Border, Color, ContentFit, Length, Shadow, Vector};
use cosmic::widget;
use cosmic::widget::icon::{Data, Handle as IconHandle};
use cosmic::widget::image::Handle as ImageHandle;
use cosmic::{Element, cosmic_theme};
use cosmic_files::item::{Item, ItemThumbnail};
use cosmic_files::mime_app::Mime;
use resvg::tiny_skia::{self, Pixmap, PixmapPaint, Transform};
use resvg::usvg;

use crate::layout::{GRID_ICONS, LIST_ICONS};

/// Around an icon, the room its shadow takes, px: an item's icon is that
/// much wider and taller than its nominal size at each side.
pub const MARGIN: f32 = 2.0;

/// How long one view may spend composing icons it has at another size.
const PACE: Duration = Duration::from_millis(4);

/// A zoom draws the icons it has, scaled; once it settles they are composed
/// at the new size, a few per frame.
struct Pace {
    left: Duration,
    /// Some were left for later.
    behind: bool,
}

static PACED: Mutex<Pace> = Mutex::new(Pace { left: PACE, behind: false });

/// The tests that build views, or count on the pace, take turns.
#[cfg(test)]
pub static PACE_TURN: Mutex<()> = Mutex::new(());

/// Before a view draws its items; `zooming`: their size is changing.
pub fn begin_view(zooming: bool) {
    let left = if zooming { Duration::ZERO } else { PACE };
    *PACED.lock().unwrap_or_else(|e| e.into_inner()) = Pace { left, behind: false };
}

/// Whether the last view drew icons of another size: one more frame.
pub fn behind() -> bool {
    PACED.lock().unwrap_or_else(|e| e.into_inner()).behind
}

/// Runs `compose` for an icon of which `other` (one of another size) could
/// be drawn meanwhile: None if this view has no time left for it.
fn paced<T>(other: bool, compose: impl FnOnce() -> T) -> Option<T> {
    if other {
        let mut pace = PACED.lock().unwrap_or_else(|e| e.into_inner());
        if pace.left.is_zero() {
            pace.behind = true;
            return None;
        }
    }
    let start = Instant::now();
    let done = compose();
    if other {
        let mut pace = PACED.lock().unwrap_or_else(|e| e.into_inner());
        pace.left = pace.left.saturating_sub(start.elapsed());
    }
    Some(done)
}

/// The size to draw meanwhile: the smallest zoom step past `size` that
/// `have` finds, else the largest under it.
fn stand_in<T>(size: u16, mut have: impl FnMut(u16) -> Option<T>) -> Option<(T, u16)> {
    let mut sizes = [&LIST_ICONS[..], &GRID_ICONS[..]].concat();
    sizes.sort_unstable_by_key(|&s| if s > size { (0, s) } else { (1, u16::MAX - s) });
    sizes.into_iter().filter(|&s| s != size).find_map(|s| Some((have(s)?, s)))
}

/// Nautilus's `.hidden-file`.
const HIDDEN: f32 = 0.55;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Key {
    Mime(Mime),
    Named(&'static str),
    /// An icon of its own (a `.desktop` file's).
    File(PathBuf),
}

/// The icons composed so far, by icon, nominal size and scale (in 1/120).
/// The theme they came from: another one starts over.
struct Cache {
    theme: String,
    lookup: Option<crate::gtk_icons::Theme>,
    entries: HashMap<(Key, u16, u32), Option<ImageHandle>>,
}

static CACHE: LazyLock<Mutex<Cache>> =
    LazyLock::new(|| Mutex::new(Cache { theme: String::new(), lookup: None, entries: HashMap::new() }));

/// The folders with an icon of their own (as `cosmic_files` lists them).
static SPECIAL_DIRS: LazyLock<HashMap<PathBuf, &'static str>> = LazyLock::new(|| {
    [
        (dirs::document_dir(), "folder-documents"),
        (dirs::download_dir(), "folder-download"),
        (dirs::audio_dir(), "folder-music"),
        (dirs::picture_dir(), "folder-pictures"),
        (dirs::public_dir(), "folder-publicshare"),
        (dirs::template_dir(), "folder-templates"),
        (dirs::video_dir(), "folder-videos"),
        (dirs::desktop_dir(), "user-desktop"),
        (dirs::home_dir(), "user-home"),
    ]
    .into_iter()
    .filter_map(|(dir, name)| Some((dir?, name)))
    .collect()
});

/// The item's thumbnail or icon, loaded at `size` and drawn at `px` (they
/// differ while a zoom grows or shrinks the icons); `fallback` is the icon
/// `cosmic_files` found for it. `on_screen`: compose its thumbnail if it
/// was not yet (that reads its file).
pub fn item<'e, M: 'e>(
    item: &Item,
    size: u16,
    px: f32,
    scale: f32,
    fallback: &IconHandle,
    on_screen: bool,
) -> Element<'e, M> {
    let opacity = if item.hidden { HIDDEN } else { 1.0 };
    match &item.thumbnail_opt {
        Some(ItemThumbnail::Image(handle, dims)) => {
            return match framed(handle, *dims, size, scale, on_screen) {
                Some((handle, size)) => composed_image(handle, size, px, opacity),
                None => thumbnail(handle.clone(), *dims, px, opacity),
            };
        }
        Some(ItemThumbnail::Svg(handle)) => {
            return widget::container(
                widget::svg(handle.clone()).width(px).height(px).content_fit(ContentFit::Contain).opacity(opacity),
            )
            .padding(MARGIN)
            .into();
        }
        _ => {}
    }
    let key = if item.metadata.is_dir() {
        Key::Named(item.path_opt().and_then(|p| SPECIAL_DIRS.get(p).copied()).unwrap_or("folder"))
    } else if item.mime == "application/x-desktop"
        && let Some(path) = file_of(fallback)
    {
        Key::File(path)
    } else {
        Key::Mime(item.mime.clone())
    };
    match composed(key, size, scale) {
        Some((handle, size)) => composed_image(handle, size, px, opacity),
        None => widget::container(
            widget::icon::icon(fallback.clone()).size(size).width(Length::Fixed(px)).height(Length::Fixed(px)).content_fit(ContentFit::Contain),
        )
        .padding(MARGIN)
        .into(),
    }
}

/// A composed icon of nominal `size` drawn at `px`, its margin scaling along
/// while it zooms.
fn composed_image<'e, M: 'e>(handle: ImageHandle, size: u16, px: f32, opacity: f32) -> Element<'e, M> {
    let drawn = px * (f32::from(size) + 2.0 * MARGIN) / f32::from(size);
    let side = px + 2.0 * MARGIN;
    widget::container(
        widget::image(handle).width(drawn).height(drawn).content_fit(ContentFit::Contain).opacity(opacity),
    )
    .center_x(side)
    .center_y(side)
    .into()
}

/// The thumbnails composed so far, by image, nominal size, scale (in 1/120)
/// and theme, and the bytes they take.
#[derive(Default)]
struct Thumbs {
    entries: HashMap<(cosmic::iced::advanced::image::Id, u16, u32, bool), Option<ImageHandle>>,
    bytes: usize,
    /// The decoded files of those composed at more than one size (someone is
    /// zooming), and the bytes they take: the next size does not decode them.
    decoded: HashMap<cosmic::iced::advanced::image::Id, Pixmap>,
    decoded_bytes: usize,
}

impl Thumbs {
    /// `handle`'s pixels, for a size `again` (it has another one already).
    fn compose(&mut self, handle: &ImageHandle, again: bool, draw: impl Fn(&Pixmap) -> ImageHandle) -> Option<ImageHandle> {
        if let Some(image) = self.decoded.get(&handle.id()) {
            return Some(draw(image));
        }
        let image = pixels(handle)?;
        let done = draw(&image);
        if again && !matches!(handle, ImageHandle::Rgba { .. }) {
            if self.decoded_bytes > DECODED_MAX {
                self.decoded.clear();
                self.decoded_bytes = 0;
            }
            self.decoded_bytes += image.data().len();
            self.decoded.insert(handle.id(), image);
        }
        Some(done)
    }
}

static THUMBS: LazyLock<Mutex<Thumbs>> = LazyLock::new(Mutex::default);

/// Past it the composed thumbnails start over (what is on screen takes far
/// less).
const THUMBS_MAX: usize = 128 << 20;
/// The same for the decoded ones.
const DECODED_MAX: usize = 48 << 20;

/// The thumbnail as Nautilus's `.file-thumbnail` draws it, in a square of
/// `size` with `MARGIN` around, at the display's pixels; composed once. With
/// it, the size it is of: while a zoom goes on, another one. None if it was
/// not composed yet and is off screen, or cannot be read.
fn framed(handle: &ImageHandle, dims: Option<(u32, u32)>, size: u16, scale: f32, on_screen: bool) -> Option<(ImageHandle, u16)> {
    let scale = if scale.is_finite() { scale.clamp(1.0, 8.0) } else { 1.0 };
    let dark = cosmic::theme::is_dark();
    let key = (handle.id(), size, (scale * 120.0).round() as u32, dark);
    let mut thumbs = THUMBS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(done) = thumbs.entries.get(&key) {
        return done.clone().map(|done| (done, size));
    }
    let other = stand_in(size, |s| thumbs.entries.get(&(key.0, s, key.2, key.3)).cloned().flatten());
    if !on_screen {
        return other;
    }
    let draw = |image: &Pixmap| {
        let (w, h) = dims.filter(|(w, h)| *w > 0 && *h > 0).unwrap_or((image.width(), image.height()));
        let k = f32::from(size) / w.max(h) as f32;
        let fit = |v: u32| (v as f32 * k).round().max(1.0);
        frame(image, (fit(w), fit(h)), f32::from(size), scale, dark)
    };
    let again = other.is_some();
    let Some(composed) = paced(again, || thumbs.compose(handle, again, draw)) else {
        return other;
    };
    if let Some(ImageHandle::Rgba { pixels, .. }) = &composed {
        if thumbs.bytes > THUMBS_MAX {
            *thumbs = Thumbs::default();
        }
        thumbs.bytes += pixels.len();
    }
    thumbs.entries.insert(key, composed.clone());
    composed.map(|done| (done, size))
}

/// A thumbnail's pixels, premultiplied: the freedesktop cache's PNGs and
/// decoded ones (others draw as they are).
fn pixels(handle: &ImageHandle) -> Option<Pixmap> {
    match handle {
        ImageHandle::Path(_, path) if path.extension().is_some_and(|e| e == "png") => {
            Pixmap::decode_png(&std::fs::read(path).ok()?).ok()
        }
        ImageHandle::Bytes(_, bytes) if bytes.starts_with(b"\x89PNG") => Pixmap::decode_png(bytes).ok(),
        ImageHandle::Rgba { width, height, pixels, .. } => {
            let mut data = pixels.to_vec();
            for p in data.chunks_exact_mut(4) {
                let a = u16::from(p[3]);
                p[..3].iter_mut().for_each(|c| *c = (u16::from(*c) * a / 255) as u8);
            }
            Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(*width, *height)?)
        }
        _ => None,
    }
}

/// `src` at `w` by `h`: each pixel the mean of those it covers.
fn shrink(src: &Pixmap, w: u32, h: u32) -> Option<Pixmap> {
    let mut out = Pixmap::new(w, h)?;
    if w >= src.width() || h >= src.height() {
        let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..Default::default() };
        let t = Transform::from_scale(w as f32 / src.width() as f32, h as f32 / src.height() as f32);
        out.draw_pixmap(0, 0, src.as_ref(), &paint, t, None);
        return Some(out);
    }
    // The source pixels under each destination one, and how much of each.
    let spans = |from: u32, to: u32| -> Vec<Vec<(usize, f32)>> {
        let k = from as f32 / to as f32;
        (0..to)
            .map(|i| {
                let (a, b) = (i as f32 * k, (i + 1) as f32 * k);
                (a as usize..(b.ceil() as usize).min(from as usize))
                    .map(|s| (s, ((b.min(s as f32 + 1.0) - a.max(s as f32)) / k).max(0.0)))
                    .collect()
            })
            .collect()
    };
    let (xs, ys) = (spans(src.width(), w), spans(src.height(), h));
    let (data, stride) = (src.data(), src.width() as usize);
    let dst = out.data_mut();
    for (y, rows) in ys.iter().enumerate() {
        for (x, cols) in xs.iter().enumerate() {
            let mut sum = [0.0f32; 4];
            for (sy, wy) in rows {
                for (sx, wx) in cols {
                    let at = (sy * stride + sx) * 4;
                    for (s, c) in sum.iter_mut().zip(&data[at..at + 4]) {
                        *s += f32::from(*c) * wx * wy;
                    }
                }
            }
            let at = (y * w as usize + x) * 4;
            for (d, s) in dst[at..at + 4].iter_mut().zip(sum) {
                *d = s.round().min(255.0) as u8;
            }
        }
    }
    Some(out)
}

/// How much of the pixel at `(x, y)` a rounded rectangle `(x, y, w, h)` of
/// corner radius `r` covers.
fn coverage(x: usize, y: usize, rect: [f32; 4], r: f32) -> f32 {
    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
    let (hw, hh) = (rect[2] / 2.0, rect[3] / 2.0);
    let dx = (px - rect[0] - hw).abs() - hw + r;
    let dy = (py - rect[1] - hh).abs() - hh + r;
    let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
    (0.5 - d).clamp(0.0, 1.0)
}

/// `.file-thumbnail`: 2 px corners over `0 1px 1px 1px rgb(0 0 0 / 18%)`, a
/// 1 px edge and a 2 px foot in libadwaita's `--shade-color`.
fn frame(image: &Pixmap, (w, h): (f32, f32), size: f32, scale: f32, dark: bool) -> ImageHandle {
    let side = ((size + 2.0 * MARGIN) * scale).round() as usize;
    let (iw, ih) = ((w * scale).round().max(1.0), (h * scale).round().max(1.0));
    let (ix, iy) = (((side as f32 - iw) / 2.0).floor(), ((side as f32 - ih) / 2.0).floor());
    let image = shrink(image, iw as u32, ih as u32);
    let layer = |dy: f32, spread: f32| -> Vec<f32> {
        let (dy, s) = (dy * scale, spread * scale);
        let rect = [ix - s, iy - s + dy, iw + 2.0 * s, ih + 2.0 * s];
        let r = (2.0 + spread) * scale;
        (0..side * side).map(|i| coverage(i % side, i / side, rect, r)).collect()
    };
    let shadow = blur(&layer(1.0, 1.0), side, side, 0.5 * scale);
    let (edge, foot) = (layer(0.0, 1.0), layer(2.0, 0.0));
    let shade = if dark { 0.25 } else { 0.07 };
    let mut rgba = Vec::with_capacity(side * side * 4);
    for i in 0..side * side {
        let (x, y) = (i % side, i / side);
        // Back to front, premultiplied; the shadows are black enough.
        let mut a = shade * foot[i];
        a = shade * edge[i] + a * (1.0 - shade * edge[i]);
        a = 0.18 * shadow[i] + a * (1.0 - 0.18 * shadow[i]);
        let cover = coverage(x, y, [ix, iy, iw, ih], 2.0 * scale);
        let pixel = image.as_ref().filter(|_| cover > 0.0).map_or([0.0; 4], |image| {
            let (x, y) = ((x as f32 - ix).clamp(0.0, iw - 1.0), (y as f32 - iy).clamp(0.0, ih - 1.0));
            image.pixel(x as u32, y as u32).map_or([0.0; 4], |p| {
                [p.red(), p.green(), p.blue(), p.alpha()].map(|c| f32::from(c) / 255.0 * cover)
            })
        });
        let a = pixel[3] + a * (1.0 - pixel[3]);
        let straight = |c: f32| if a > 0.0 { (c / a * 255.0).round().min(255.0) as u8 } else { 0 };
        rgba.extend([straight(pixel[0]), straight(pixel[1]), straight(pixel[2]), (a * 255.0).round() as u8]);
    }
    ImageHandle::from_rgba(side as u32, side as u32, rgba)
}

/// A thumbnail not composed (see `framed`), contained in `px`: 2 px corners, a 1 px edge and the shadow
/// Nautilus's `.file-thumbnail` has.
fn thumbnail<'e, M: 'e>(handle: ImageHandle, dims: Option<(u32, u32)>, px: f32, opacity: f32) -> Element<'e, M> {
    let (w, h) = match dims {
        Some((w, h)) if w > 0 && h > 0 => {
            let k = px / w.max(h) as f32;
            ((w as f32 * k).round().max(1.0), (h as f32 * k).round().max(1.0))
        }
        _ => (px, px),
    };
    let image = widget::image(handle)
        .width(w)
        .height(h)
        .content_fit(if dims.is_some() { ContentFit::Fill } else { ContentFit::Contain })
        .filter_method(widget::image::FilterMethod::Linear)
        .border_radius(2.0)
        .opacity(opacity);
    let image: Element<'e, M> = if dims.is_none() {
        image.into()
    } else {
        let framed = cosmic::style::Container::custom(move |theme: &cosmic::Theme| {
            let theme: &cosmic_theme::Theme = theme.cosmic();
            // libadwaita's `--shade-color`.
            let shade = if theme.is_dark { 0.25 } else { 0.07 };
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color::from_rgba8(0, 0, 6, shade * opacity))),
                border: Border { radius: 3.0.into(), ..Default::default() },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.18 * opacity),
                    offset: Vector::new(0.0, 1.0),
                    blur_radius: 1.0,
                },
                ..Default::default()
            }
        });
        widget::container(image).padding(1.0).class(framed).into()
    };
    let side = px + 2.0 * MARGIN;
    widget::container(image).center_x(side).center_y(side).into()
}

fn file_of(handle: &IconHandle) -> Option<PathBuf> {
    match &handle.data {
        Data::Svg(svg) => match svg.data() {
            cosmic::iced::advanced::svg::Data::Path(path) => Some(path.clone()),
            cosmic::iced::advanced::svg::Data::Bytes(_) => None,
        },
        Data::Image(ImageHandle::Path(_, path)) => Some(path.clone()),
        Data::Image(_) => None,
    }
}

/// The names a file type's icon goes by, the generic one last.
fn mime_names(mime: &Mime) -> Vec<String> {
    let cache = cosmic_files::mime_icon::MIME_ICON_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let mut names = cache.shared_mime_info.lookup_icon_names(mime);
    names.push(cosmic_files::mime_icon::FALLBACK_MIME_ICON.to_string());
    names
}

/// `key`'s icon at `size` and `scale`, composed once, and the size it is of
/// (another one while a zoom goes on).
fn composed(key: Key, size: u16, scale: f32) -> Option<(ImageHandle, u16)> {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let theme = cosmic::icon_theme::default();
    let cache = &mut *cache;
    if cache.theme != theme {
        cache.entries.clear();
        cache.lookup = None;
        cache.theme = theme;
    }
    let theme = cache.lookup.get_or_insert_with(|| crate::gtk_icons::Theme::load(&cache.theme));
    let scale = if scale.is_finite() { scale.clamp(1.0, 8.0) } else { 1.0 };
    let at = |key: &Key, size: u16| (key.clone(), size, (scale * 120.0).round() as u32);
    if let Some(done) = cache.entries.get(&at(&key, size)) {
        return done.clone().map(|done| (done, size));
    }
    let other = stand_in(size, |s| cache.entries.get(&at(&key, s)).cloned().flatten());
    let done = paced(other.is_some(), || {
        // GTK looks icons up at the integer scale, then scales down.
        let whole = scale.ceil() as u16;
        let file = match &key {
            Key::Named(name) => theme.find(&[name, "folder"], size, whole),
            Key::Mime(mime) => {
                let names = mime_names(mime);
                theme.find(&names.iter().map(String::as_str).collect::<Vec<_>>(), size, whole)
            }
            Key::File(path) => Some(path.clone()),
        }?;
        let icon = load(&file, f32::from(size) * scale)?;
        Some(with_shadow(&icon, scale))
    });
    let Some(done) = done else {
        return other;
    };
    cache.entries.insert(at(&key, size), done.clone());
    done.map(|done| (done, size))
}

/// The icon in `file`, contained in a square of `side` physical px.
fn load(file: &std::path::Path, side: f32) -> Option<Pixmap> {
    let px = side.round().max(1.0) as u32;
    let mut out = Pixmap::new(px, px)?;
    let bytes = std::fs::read(file).ok()?;
    let fit = |w: f32, h: f32| {
        let k = (px as f32 / w).min(px as f32 / h);
        Transform::from_row(k, 0.0, 0.0, k, (px as f32 - w * k) / 2.0, (px as f32 - h * k) / 2.0)
    };
    if file.extension().is_some_and(|e| e == "png") {
        let png = Pixmap::decode_png(&bytes).ok()?;
        let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
        out.draw_pixmap(0, 0, png.as_ref(), &paint, fit(png.width() as f32, png.height() as f32), None);
    } else {
        let tree = usvg::Tree::from_data(&bytes, &usvg::Options::default()).ok()?;
        resvg::render(&tree, fit(tree.size().width(), tree.size().height()), &mut out.as_mut());
    }
    Some(out)
}

/// `icon` with the shadow under it, `MARGIN` around.
fn with_shadow(icon: &Pixmap, scale: f32) -> ImageHandle {
    let margin = (MARGIN * scale).round() as usize;
    let (iw, ih) = (icon.width() as usize, icon.height() as usize);
    let (w, h) = (iw + 2 * margin, ih + 2 * margin);
    let mut alpha = vec![0.0f32; w * h];
    let down = scale.round() as usize;
    for (i, p) in icon.pixels().iter().enumerate() {
        let (x, y) = (i % iw + margin, i / iw + margin + down);
        if y < h {
            alpha[y * w + x] = f32::from(p.alpha()) / 255.0;
        }
    }
    let shadow = blur(&alpha, w, h, scale);
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let inside = (margin..margin + iw).contains(&x) && (margin..margin + ih).contains(&y);
            let icon = inside
                .then(|| icon.pixel((x - margin) as u32, (y - margin) as u32))
                .flatten()
                .map_or([0.0; 4], |p| [p.red(), p.green(), p.blue(), p.alpha()].map(|c| f32::from(c) / 255.0));
            // Premultiplied icon over black at the shadow's alpha, made straight.
            let a = icon[3] + 0.3 * shadow[y * w + x] * (1.0 - icon[3]);
            let straight = |c: f32| if a > 0.0 { (c / a * 255.0).round().min(255.0) as u8 } else { 0 };
            rgba.extend([straight(icon[0]), straight(icon[1]), straight(icon[2]), (a * 255.0).round() as u8]);
        }
    }
    ImageHandle::from_rgba(w as u32, h as u32, rgba)
}

/// A Gaussian blur of `sigma` px.
fn blur(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    let r = (3.0 * sigma).ceil() as isize;
    let mut kernel: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f32 = kernel.iter().sum();
    kernel.iter_mut().for_each(|k| *k /= sum);
    let pass = |src: &[f32], horizontal: bool| -> Vec<f32> {
        (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as isize, (i / w) as isize);
                (-r..=r)
                    .zip(&kernel)
                    .map(|(d, k)| {
                        let (x, y) = if horizontal { (x + d, y) } else { (x, y + d) };
                        let inside = x >= 0 && y >= 0 && x < w as isize && y < h as isize;
                        if inside { k * src[y as usize * w + x as usize] } else { 0.0 }
                    })
                    .sum()
            })
            .collect()
    };
    pass(&pass(src, true), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zoom_draws_the_nearest_size_it_has() {
        let has = |sizes: &'static [u16]| move |s: u16| sizes.contains(&s).then_some(());
        assert_eq!(stand_in(40, has(&[16, 32, 48, 64])), Some(((), 48)));
        assert_eq!(stand_in(64, has(&[16, 32, 48])), Some(((), 48)));
        assert_eq!(stand_in(16, has(&[16])), None);
        assert_eq!(stand_in(16, has(&[])), None);
    }

    #[test]
    fn a_zoom_decodes_a_thumbnail_once_and_waits_for_the_zoom_to_settle() {
        let _turn = PACE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let file = std::env::temp_dir().join(format!("lume-files-zoom-{}.png", std::process::id()));
        let mut image = Pixmap::new(128, 64).unwrap();
        image.fill(tiny_skia::Color::from_rgba8(10, 200, 10, 255));
        image.save_png(&file).unwrap();
        let handle = ImageHandle::from_path(&file);
        let at = |size: u16| framed(&handle, Some((128, 64)), size, 1.6, true).map(|(done, of)| {
            let ImageHandle::Rgba { width, .. } = done else { panic!("not pixels") };
            (width, of)
        });
        // The first time, zooming or not: there is nothing else to draw.
        begin_view(true);
        assert_eq!(at(32), Some((58, 32)));
        assert!(!behind());
        // While it zooms, the one it has.
        assert_eq!(at(40), Some((58, 32)));
        assert!(behind());
        begin_view(false);
        assert_eq!(at(40), Some((70, 40)));
        assert!(!behind());
        // The next sizes read no file, at the display's pixels all the same.
        std::fs::remove_file(&file).unwrap();
        for (size, side) in [(48, 83), (56, 96), (64, 109)] {
            begin_view(false);
            assert_eq!(at(size), Some((side, size)));
        }
    }

    #[test]
    fn the_shadow_falls_under_the_icon() {
        let mut icon = Pixmap::new(8, 8).unwrap();
        icon.fill(tiny_skia::Color::from_rgba8(200, 10, 10, 255));
        let ImageHandle::Rgba { width, height, pixels, .. } = with_shadow(&icon, 1.0) else { panic!("not pixels") };
        assert_eq!((width, height), (12, 12));
        let at = |x: usize, y: usize| &pixels[(y * 12 + x) * 4..][..4];
        assert_eq!(at(5, 5), [200, 10, 10, 255]);
        // Darker below than above, black, never past 30 %.
        assert!(at(6, 10)[3] > at(6, 1)[3] && at(6, 10)[3] <= 77);
        assert_eq!(&at(6, 10)[..3], [0, 0, 0]);
    }

    #[test]
    fn shrinking_keeps_the_mean() {
        let mut src = Pixmap::new(6, 3).unwrap();
        for (i, p) in src.data_mut().chunks_exact_mut(4).enumerate() {
            p.copy_from_slice(if i % 6 < 3 { &[200, 0, 0, 255] } else { &[0, 100, 0, 255] });
        }
        let out = shrink(&src, 4, 2).unwrap();
        let row: Vec<&[u8]> = out.data()[..16].chunks_exact(4).collect();
        assert_eq!(row[0], [200, 0, 0, 255]);
        assert_eq!(row[3], [0, 100, 0, 255]);
    }

    #[test]
    fn a_frame_rounds_the_corners_and_shades_around() {
        let mut image = Pixmap::new(20, 10).unwrap();
        image.fill(tiny_skia::Color::from_rgba8(10, 200, 10, 255));
        let ImageHandle::Rgba { width, pixels, .. } = frame(&image, (20.0, 10.0), 20.0, 1.0, false) else {
            panic!("not pixels")
        };
        assert_eq!(width, 24);
        let at = |x: usize, y: usize| &pixels[(y * 24 + x) * 4..][..4];
        assert_eq!(at(12, 12), [10, 200, 10, 255]);
        assert!(at(2, 7)[3] < 255, "the corner is square");
        assert!(at(12, 17)[3] > at(12, 6)[3], "the shadow falls down");
        assert_eq!(at(12, 1)[3], 0);
    }
}
