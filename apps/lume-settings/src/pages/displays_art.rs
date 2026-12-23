//! The pictures of Displays, drawn as vector paths so they stay crisp at
//! any scale: a screen (thin bezel over a cover-cropped wallpaper thumbnail,
//! the menu bar on the main one), a phone and a tablet in the true
//! proportions of their panels, the capsule of a Universal Control stretch,
//! and the wire (or bridge) from it to its device. The same pieces draw the
//! Monitors tab and the Universal Control scene, in the look Gabriel
//! chose in the F66 preview («B · Mesa com ponte»): a dotted table, soft
//! shadows, a numbered name chip and a gradient bridge from each stretch to
//! its device.
//!
//! Every size is in canvas px at 1x. The wgpu renderer fills canvas paths
//! as triangles with no coverage (the app runs without MSAA, which costs
//! every frame), so a scene is not drawn on the window's canvas but
//! rasterized by tiny-skia (analytic coverage, smooth like the SDF quads)
//! at the output's physical scale, once per change of the scene, its size
//! or the scale ([`Raster`]); scrolling only moves the image. While a piece
//! is dragged the scene is drawn as paths: a raster per frame costs more.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use cosmic::iced::advanced::text::{self as core_text, Paragraph as _};
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::font::Weight;
use cosmic::iced::widget::canvas::{
    self, Fill, Frame, LineCap, LineDash, Path, Stroke, fill, gradient, path,
};
use cosmic::iced::{Color, Pixels, Point, Rectangle, Size, Vector};
use cosmic::widget::image;

use lume_ui::text::Style;

use crate::widgets;

/// What the GPU image cache knows an image by.
type ImageId = cosmic::iced::advanced::image::Id;

thread_local! {
    /// The software renderer the scenes are rasterized with (`None` inside:
    /// it could not be made; outside: not tried yet, or let go of with the
    /// window, see [`release_all`]).
    static SOFT: RefCell<Option<Option<cosmic::Renderer>>> = const { RefCell::new(None) };
}

/// Images a [`Raster`] let go of, for the next update to evict from the GPU
/// cache: a `draw` cannot reach it, and the cache alone keeps an image a
/// minute of drawn frames (none while the window is hidden).
static STALE: Mutex<Vec<ImageId>> = Mutex::new(Vec::new());
/// Images a [`Raster`] holds now.
static HELD: Mutex<Vec<ImageId>> = Mutex::new(Vec::new());
/// One more each time the window goes: what was held before is gone.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// iced_wgpu uploads an image in the frame it is first drawn only under
/// 2 MiB (its `MAX_SYNC_SIZE`); a bigger one goes up on a worker and is
/// missing from that frame. A scene goes in strips under that.
const MAX_STRIP_BYTES: usize = 2 * 1024 * 1024 - 1;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn with_soft<T>(f: impl FnOnce(&mut cosmic::Renderer) -> T) -> Option<T> {
    use cosmic::iced::advanced::renderer::Headless;
    SOFT.with(|slot| {
        let mut slot = slot.borrow_mut();
        let soft = slot.get_or_insert_with(|| {
            let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
            cosmic::iced::futures::executor::block_on(new).filter(|r| matches!(r, cosmic::Renderer::Secondary(_)))
        });
        soft.as_mut().map(f)
    })
}

/// Whether scenes drawn on `renderer` are rasterized: not when it is
/// tiny-skia already (its paths are smooth), nor without a software renderer.
pub fn raster_available(renderer: &cosmic::Renderer) -> bool {
    !matches!(renderer, cosmic::Renderer::Secondary(_)) && with_soft(|_| ()).is_some()
}

/// The images let go of since the last call, to evict.
pub fn stale_images() -> Vec<ImageId> {
    std::mem::take(&mut *lock(&STALE))
}

/// The window goes: every image of a scene, to evict now (while a window
/// still reaches the cache), and the software renderer is dropped. A scene
/// drawn after is rasterized again.
pub fn release_all() -> Vec<ImageId> {
    GENERATION.fetch_add(1, Ordering::Relaxed);
    SOFT.with(|soft| soft.borrow_mut().take());
    let mut ids = stale_images();
    ids.append(&mut lock(&HELD));
    ids
}

/// A scene rasterized with analytic antialiasing, kept until its key, its
/// size or the output's scale change. Both [`Pass`]es go in, in order, as
/// two layers (so the thumbnails sit under the bezels), and the image is
/// drawn 1:1 on the physical grid (snapped, nearest sampling): no blur, even
/// at a fractional offset. A new image lets the old one go from the GPU.
pub struct Raster<K> {
    last: RefCell<Option<Shot<K>>>,
}

struct Shot<K> {
    key: K,
    size: Size,
    scale: f32,
    generation: u64,
    strips: Vec<(image::Handle, Rectangle)>,
}

impl<K> Default for Raster<K> {
    fn default() -> Self {
        Self { last: RefCell::new(None) }
    }
}

impl<K> Drop for Raster<K> {
    fn drop(&mut self) {
        self.forget();
    }
}

impl<K> Raster<K> {
    /// Lets the image go (the scene is drawn as paths for now: while it is
    /// dragged, a raster per frame would cost far more than the paths).
    pub fn forget(&self) {
        let Some(shot) = self.last.borrow_mut().take() else { return };
        // Of an older window: evicted with it already.
        if shot.generation == GENERATION.load(Ordering::Relaxed) {
            let ids: Vec<ImageId> = shot.strips.iter().map(|(h, _)| h.id()).collect();
            lock(&HELD).retain(|id| !ids.contains(id));
            lock(&STALE).extend(ids);
        }
    }
}

impl<K: PartialEq> Raster<K> {
    /// The scene as an image (`None`: no software renderer).
    pub fn draw(
        &self,
        renderer: &cosmic::Renderer,
        size: Size,
        key: K,
        paint: impl Fn(&mut Frame<cosmic::Renderer>, Pass),
    ) -> Option<canvas::Geometry<cosmic::Renderer>> {
        let scale = lume_ui::scroll::display_scale();
        let generation = GENERATION.load(Ordering::Relaxed);
        let fresh = matches!(&*self.last.borrow(), Some(s) if s.key == key && s.size == size && s.scale == scale && s.generation == generation);
        if !fresh {
            self.forget();
            let (px, pw, ph) = rasterize(size, scale, &paint)?;
            let strips = strips(&px, pw, ph, scale);
            lock(&HELD).extend(strips.iter().map(|(h, _)| h.id()));
            *self.last.borrow_mut() = Some(Shot { key, size, scale, generation, strips });
        }
        let mut frame = Frame::new(renderer, size);
        for (handle, at) in &self.last.borrow().as_ref()?.strips {
            frame.draw_image(
                *at,
                canvas::Image::new(handle.clone()).filter_method(image::FilterMethod::Nearest).snap(true),
            );
        }
        Some(frame.into_geometry())
    }
}

/// The two passes of a scene `size` big, at `scale`: straight-alpha RGBA,
/// whole physical pixels wide and high.
fn rasterize(
    size: Size,
    scale: f32,
    paint: &impl Fn(&mut Frame<cosmic::Renderer>, Pass),
) -> Option<(Vec<u8>, u32, u32)> {
    use cosmic::iced::advanced::Renderer as _;
    use cosmic::iced::advanced::graphics::geometry::Renderer as _;
    use cosmic::iced::advanced::renderer::Headless as _;
    let (pw, ph) = ((size.width * scale).round().max(1.0) as u32, (size.height * scale).round().max(1.0) as u32);
    with_soft(|soft| {
        let bounds = Rectangle::new(Point::ORIGIN, size);
        soft.reset(bounds);
        for pass in [Pass::Under, Pass::Over] {
            let mut frame = Frame::new(&*soft, size);
            paint(&mut frame, pass);
            let geometry = frame.into_geometry();
            soft.with_layer(bounds, |r| r.draw_geometry(geometry));
        }
        let mut px = soft.screenshot(cosmic::iced::Size::new(pw, ph), scale, Color::TRANSPARENT);
        unpremultiply(&mut px);
        (px, pw, ph)
    })
}

/// A `pw`×`ph` image in strips under [`MAX_STRIP_BYTES`], each with where
/// it goes (logical px at `scale`, on whole physical rows).
fn strips(px: &[u8], pw: u32, ph: u32, scale: f32) -> Vec<(image::Handle, Rectangle)> {
    let row = 4 * pw as usize;
    let rows = (MAX_STRIP_BYTES / row).max(1) as u32;
    (0..ph)
        .step_by(rows as usize)
        .map(|y| {
            let h = rows.min(ph - y);
            let bytes = px[y as usize * row..(y + h) as usize * row].to_vec();
            let at = Rectangle::new(Point::new(0.0, y as f32 / scale), Size::new(pw as f32 / scale, h as f32 / scale));
            (image::Handle::from_rgba(pw, h, bytes), at)
        })
        .collect()
}

/// tiny-skia's pixels are premultiplied; images hold straight alpha.
fn unpremultiply(rgba: &mut [u8]) {
    for p in rgba.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

/// The colours the pictures take from the page's look.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub accent: Color,
    /// The ring around the chosen screen.
    pub ring: Color,
    /// The accent as an ink on the card: a dark one is lost on a dark card.
    pub accent_ink: Color,
    pub fg: Color,
    pub fg_subtle: Color,
    pub card: Color,
    pub card_edge: Color,
    pub content: Color,
    /// The new look's table: screens with no bezel on the card itself, and
    /// what is written on them on its plates.
    pub new: bool,
}

impl Palette {
    pub fn of(look: &crate::look::Look) -> Self {
        Self {
            dark: look.dark,
            accent: look.accent,
            ring: crate::widgets::chosen_ink(look),
            accent_ink: look.palette.on_soft(look.accent, look.card_bg),
            fg: look.fg,
            fg_subtle: look.fg_subtle,
            card: look.card_bg,
            card_edge: look.card_edge,
            content: look.content_bg,
            new: crate::widgets::nevoa(),
        }
    }
    /// What the screens are on.
    pub fn table(&self) -> Color {
        if self.new { self.card } else { self.content }
    }
    fn bezel(&self) -> Color {
        if self.dark {
            Color::from_rgb8(0x0B, 0x0B, 0x0D)
        } else {
            Color::from_rgb8(0x1C, 0x1C, 0x1E)
        }
    }
    fn rim(&self) -> Color {
        if self.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.14)
        } else {
            Color::from_rgba(0.0, 0.0, 0.0, 0.28)
        }
    }
    /// The tray's well and an off screen's fill.
    pub fn well(&self) -> Color {
        if self.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.035)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.035)
        }
    }
    fn dot(&self) -> Color {
        if self.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.07)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.09)
        }
    }
    fn shadow(&self, a: f32) -> Color {
        if self.dark {
            Color::from_rgba(0.0, 0.0, 0.0, a)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, a)
        }
    }
    /// The menu bar on the main screen, in the top bar's own material
    /// (`lume_ui::palette::PopupGlass`: a 246 gray, 34 in the dark), more
    /// opaque than the bar's card since the thumbnail has no blur under it.
    pub fn menu_bar(&self) -> Color {
        let v = if self.dark { 34 } else { 246 };
        Color::from_rgba8(v, v, v, 0.82)
    }
    /// The hairline at the menu bar's foot, as the top bar's (`bar_hairline`).
    fn menu_bar_rule(&self) -> Color {
        Color::from_rgba(0.0, 0.0, 0.0, if self.dark { 0.30 } else { 0.10 })
    }
    /// The dots standing for the bar's items: the material's subtle ink.
    fn menu_bar_ink(&self) -> Color {
        if self.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.65)
        } else {
            Color::from_rgba(0.0, 0.0, 0.0, 0.60)
        }
    }
}

pub fn alpha(c: Color, a: f32) -> Color {
    Color { a: c.a * a, ..c }
}

/// A rounded rectangle (the radius is clamped to fit).
pub fn rr(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    let (w, h) = (w.max(0.5), h.max(0.5));
    Path::rounded_rectangle(
        Point::new(x, y),
        Size::new(w, h),
        r.clamp(0.0, w.min(h) / 2.0).into(),
    )
}

fn rr_in(b: &mut path::Builder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    let (w, h) = (w.max(0.5), h.max(0.5));
    b.rounded_rectangle(
        Point::new(x, y),
        Size::new(w, h),
        r.clamp(0.0, w.min(h) / 2.0).into(),
    );
}

fn round(width: f32, color: Color) -> Stroke<'static> {
    Stroke::default()
        .with_color(color)
        .with_width(width)
        .with_line_cap(LineCap::Round)
}

fn dashed(width: f32, color: Color, dash: &'static [f32]) -> Stroke<'static> {
    Stroke {
        line_dash: LineDash {
            segments: dash,
            offset: 0,
        },
        ..round(width, color)
    }
}

fn linear(from: Point, to: Point, stops: &[(f32, Color)]) -> Fill {
    let mut g = gradient::Linear::new(from, to);
    for &(o, c) in stops {
        g = g.add_stop(o, c);
    }
    g.into()
}

/// The width of `s` at `px` in the UI font (to size the name pills).
pub fn text_w(s: &str, px: f32, weight: Weight) -> f32 {
    <cosmic::Renderer as core_text::Renderer>::Paragraph::with_text(core_text::Text {
        content: s,
        bounds: Size::new(f32::INFINITY, f32::INFINITY),
        size: px.into(),
        line_height: core_text::LineHeight::Absolute((px * 1.3).into()),
        font: widgets::font(weight),
        align_x: core_text::Alignment::Default,
        align_y: Vertical::Top,
        shaping: core_text::Shaping::Advanced,
        wrapping: core_text::Wrapping::None,
        ellipsize: core_text::Ellipsize::None,
    })
    .min_bounds()
    .width
}

pub fn label(
    frame: &mut Frame<cosmic::Renderer>,
    s: &str,
    at: Point,
    px: f32,
    color: Color,
    weight: Weight,
    align: Horizontal,
) {
    frame.fill_text(canvas::Text {
        content: s.to_string(),
        position: at,
        color,
        size: Pixels(px),
        font: widgets::font(weight),
        align_x: align.into(),
        align_y: Vertical::Center,
        ..canvas::Text::default()
    });
}

/// The table under the screens: a dot every 16 px.
pub fn dots(frame: &mut Frame<cosmic::Renderer>, area: Rectangle, pal: &Palette) {
    if pal.new {
        return;
    }
    let dots = Path::new(|b| {
        let mut x = area.x + 12.0;
        while x < area.x + area.width {
            let mut y = area.y + 12.0;
            while y < area.y + area.height {
                b.circle(Point::new(x, y), 0.8);
                y += 16.0;
            }
            x += 16.0;
        }
    });
    frame.fill(&dots, pal.dot());
}

/// A soft shadow under a rounded shape: three widening layers.
fn shadow(
    frame: &mut Frame<cosmic::Renderer>,
    r: Rectangle,
    radius: f32,
    pal: &Palette,
    strength: f32,
) {
    for (o, a) in [(6.0, 0.05), (3.0, 0.07), (1.2, 0.10)] {
        frame.fill(
            &rr(
                r.x - o / 2.0,
                r.y + o / 2.0,
                r.width + o,
                r.height + o,
                radius + o / 2.0,
            ),
            pal.shadow(a * strength),
        );
    }
}

/// A wallpaper thumbnail. Every proportion it is drawn in gets its own
/// crop, cut once from the pixels: a canvas clip does not hold images on
/// every renderer (tiny-skia draws them whole).
#[derive(Debug, Clone)]
pub struct Wall {
    width: u32,
    height: u32,
    rgba: Arc<Vec<u8>>,
    crops: Arc<Mutex<HashMap<u32, image::Handle>>>,
}

impl PartialEq for Wall {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.rgba, &other.rgba)
    }
}

impl Wall {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        Self {
            width,
            height,
            rgba: Arc::new(rgba),
            crops: Arc::default(),
        }
    }

    /// The middle of the thumbnail in the proportion `ratio` (width over
    /// height, in hundredths), as large as it fits.
    fn cut(&self, ratio: f32) -> image::Handle {
        let key = (ratio * 100.0).round().clamp(10.0, 1000.0) as u32;
        let mut crops = self.crops.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = crops.get(&key) {
            return h.clone();
        }
        let want = key as f32 / 100.0;
        let (w, h) = (self.width.max(1), self.height.max(1));
        let (cw, ch) = if want > w as f32 / h as f32 {
            (w, ((w as f32 / want).round() as u32).clamp(1, h))
        } else {
            (((h as f32 * want).round() as u32).clamp(1, w), h)
        };
        let (x0, y0) = ((w - cw) / 2, (h - ch) / 2);
        let mut px = Vec::with_capacity((cw * ch * 4) as usize);
        for y in y0..y0 + ch {
            let at = ((y * w + x0) * 4) as usize;
            px.extend_from_slice(self.rgba.get(at..at + (cw * 4) as usize).unwrap_or(&[]));
        }
        let handle = image::Handle::from_rgba(cw, ch, px);
        if crops.len() > 32 {
            crops.clear();
        }
        crops.insert(key, handle.clone());
        handle
    }
}

/// Draws `wall` cover-cropped into `r`.
fn wall_in(frame: &mut Frame<cosmic::Renderer>, wall: &Wall, r: Rectangle, opacity: f32) {
    if r.width < 1.0 || r.height < 1.0 {
        return;
    }
    frame.draw_image(
        r,
        canvas::Image::new(wall.cut(r.width / r.height)).opacity(opacity),
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenState {
    On,
    Mirror,
    Off,
}

/// What a screen shows besides its wallpaper.
#[derive(Debug, Clone, PartialEq)]
pub struct Screen<'a> {
    pub label: &'a str,
    /// A second line (Monitors tab): mode and scale, «Espelha …», «Desligada».
    pub sub: Option<&'a str>,
    /// Its number, as Identify Displays shows it (on the name chip).
    pub num: usize,
    pub main: bool,
    pub state: ScreenState,
    pub selected: bool,
}

/// A canvas draws its images over all its shapes (and under its text), so
/// a scene with thumbnails is two canvases stacked: `Under` (the panel, the
/// shadows, the wallpapers and the tray) and `Over` (bezels, chips, devices,
/// capsules), which cuts holes where a thumbnail must show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    Under,
    Over,
}

const BEZEL: f32 = 2.6;

/// The menu bar's height in a screen of `r` (also its hit area).
pub fn menu_bar_h(r: Rectangle) -> f32 {
    ((r.height - 2.0 * BEZEL) * 0.045).max(3.0)
}

/// The menu bar across the top of `inner`, `mb` tall: its top corners round
/// as the thumbnail's (`corner`), so it never shows past them, and its foot on
/// a whole physical row with a one-pixel hairline, as the top bar's; three
/// dots stand for its items (the system chip left, the status and the clock
/// right) where there is room for them.
/// Where the menu bar goes in `inner` at `scale`: its foot (on a whole
/// physical row, inside `inner`), the radius of its top corners, the hairline's
/// height and, where there is room, the dots' centres and radius. None when the
/// thumbnail is too small to hold a bar at all.
#[derive(Debug, Clone, PartialEq)]
struct MenuBar {
    foot: f32,
    radius: f32,
    px: f32,
    dots: Option<([f32; 3], f32, f32)>,
}

fn menu_bar_geometry(inner: Rectangle, mb: f32, corner: f32, scale: f32) -> Option<MenuBar> {
    let px = 1.0 / scale;
    if !(inner.width > 0.0 && inner.height >= px && mb > 0.0) {
        return None;
    }
    let (x, y, w) = (inner.x, inner.y, inner.width);
    let foot = (((y + mb.min(inner.height)) * scale).round() / scale).clamp(y + px, y + inner.height);
    let radius = corner.min(foot - y).min(w / 2.0).max(0.0);
    let h = foot - y;
    let dots = (h >= 4.0 && w >= 60.0).then(|| {
        let d = (h * 0.2).clamp(0.8, 1.5);
        ([x + 6.0 + d, x + w - 6.0 - d, x + w - 6.0 - 4.5 * d], y + (h - px) / 2.0, d)
    });
    Some(MenuBar { foot, radius, px, dots })
}

fn menu_bar(frame: &mut Frame<cosmic::Renderer>, inner: Rectangle, mb: f32, corner: f32, pal: &Palette) {
    // The same scale as the table's image (`Raster::draw`).
    let Some(g) = menu_bar_geometry(inner, mb, corner, lume_ui::scroll::display_scale()) else {
        return;
    };
    let (x, y, w, r) = (inner.x, inner.y, inner.width, g.radius);
    let bar = Path::new(|b| {
        b.move_to(Point::new(x, g.foot));
        b.line_to(Point::new(x, y + r));
        b.arc_to(Point::new(x, y), Point::new(x + r, y), r);
        b.line_to(Point::new(x + w - r, y));
        b.arc_to(Point::new(x + w, y), Point::new(x + w, y + r), r);
        b.line_to(Point::new(x + w, g.foot));
        b.close();
    });
    frame.fill(&bar, pal.menu_bar());
    frame.fill_rectangle(Point::new(x, g.foot - g.px), Size::new(w, g.px), pal.menu_bar_rule());
    if let Some((xs, cy, d)) = g.dots {
        let dots = Path::new(|b| {
            for cx in xs {
                b.circle(Point::new(cx, cy), d);
            }
        });
        frame.fill(&dots, pal.menu_bar_ink());
    }
}

/// Where a Dock is on a screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Foot,
    Left,
    Right,
}

/// The Dock at the foot of the main screen.
fn small_dock(frame: &mut Frame<cosmic::Renderer>, inner: Rectangle, pal: &Palette) {
    dock(frame, inner, Side::Foot, 0.0, pal);
}

/// A Dock on `side` of `inner`, `lift` away from where it is.
fn dock(frame: &mut Frame<cosmic::Renderer>, inner: Rectangle, side: Side, lift: f32, pal: &Palette) {
    let icon = (inner.width * 0.018).clamp(2.5, 7.0);
    let (pitch, pad) = (icon * 1.3, icon * 0.45);
    let (long, thick) = (pitch * 8.0 - (pitch - icon) + 2.0 * pad, icon + 2.0 * pad);
    let gap = icon * 0.5 + lift;
    let mid = inner.center();
    let (x, y, w, h) = match side {
        Side::Foot => (mid.x - long / 2.0, inner.y + inner.height - thick - gap, long, thick),
        Side::Left => (inner.x + gap, mid.y - long / 2.0, thick, long),
        Side::Right => (inner.x + inner.width - thick - gap, mid.y - long / 2.0, thick, long),
    };
    frame.fill(&rr(x, y, w, h, thick * 0.3), pal.card);
    for (i, info) in crate::sections::ALL.iter().take(8).enumerate() {
        let along = pitch * i as f32;
        let (dx, dy) = if side == Side::Foot { (along, 0.0) } else { (0.0, along) };
        frame.fill(&rr(x + pad + dx, y + pad + dy, icon, icon, icon * 0.27), info.color());
    }
}

/// A screen of the Dock's page, in the new look: its wallpaper (`Under`), and
/// over it the bar, the Dock if it has one there, and the corners, cut out of
/// `ground`, what the screen is on. With `ring`, an edge in it.
pub struct Plain {
    pub ground: Color,
    pub dock: Option<(Side, f32)>,
    pub ring: Option<Color>,
}

pub fn plain_screen(frame: &mut Frame<cosmic::Renderer>, r: Rectangle, s: &Plain, pal: &Palette, wall: Option<&Wall>, pass: Pass) {
    let corner = (r.height * 0.09).min(10.0);
    if pass == Pass::Under {
        match wall {
            Some(wall) => wall_in(frame, wall, r, 1.0),
            None => frame.fill(&Path::rectangle(r.position(), r.size()), pal.well()),
        }
        return;
    }
    menu_bar(frame, r, menu_bar_h(r), corner, pal);
    if let Some((side, lift)) = s.dock {
        dock(frame, r, side, lift, pal);
    }
    // A pixel past the wallpaper, whose edge is between two.
    let around = Path::new(|b| {
        rr_in(b, r.x - 1.0, r.y - 1.0, r.width + 2.0, r.height + 2.0, 0.0);
        rr_in(b, r.x, r.y, r.width, r.height, corner);
    });
    frame.fill(&around, Fill { rule: fill::Rule::EvenOdd, ..Fill::from(s.ground) });
    if let Some(ring) = s.ring {
        frame.stroke(&rr(r.x, r.y, r.width, r.height, corner), Stroke::default().with_color(ring).with_width(2.0));
    }
}

/// The new look's name and mode of a screen, each on a plate of the card's.
fn name_plates(frame: &mut Frame<cosmic::Renderer>, inner: Rectangle, mb: f32, s: &Screen, pal: &Palette) {
    let (x, y, h) = (inner.x + 6.0, inner.y + mb + 6.0, 19.0);
    let num = s.num.to_string();
    let (name, mode) = (Style::Subheadline, Style::Caption);
    let (px, heavy) = (name.token(lume_ui::tokens::now()).size, name.emphasized_weight());
    let num_w = text_w(&num, px, heavy);
    let w = 7.0 + num_w + 5.0 + text_w(s.label, px, heavy) + 8.0;
    if w >= inner.width - 8.0 {
        return;
    }
    frame.fill(&rr(x, y, w, h, h / 2.0), pal.card);
    let mid = y + h / 2.0;
    label(frame, &num, Point::new(x + 7.0, mid), px, pal.accent_ink, heavy, Horizontal::Left);
    label(frame, s.label, Point::new(x + 12.0 + num_w, mid), px, pal.fg, heavy, Horizontal::Left);
    let Some(sub) = s.sub else { return };
    let px = mode.token(lume_ui::tokens::now()).size;
    let w = text_w(sub, px, mode.weight()) + 15.0;
    if w < inner.width - 8.0 && inner.height - mb > 50.0 {
        let y = y + h + 3.0;
        frame.fill(&rr(x, y, w, 16.0, 8.0), pal.card);
        label(frame, sub, Point::new(x + 7.0, y + 8.0), px, pal.fg_subtle, mode.weight(), Horizontal::Left);
    }
}

/// One screen in `r`: thin bezel, wallpaper, menu bar on the main one, name.
pub fn screen(
    frame: &mut Frame<cosmic::Renderer>,
    r: Rectangle,
    s: &Screen,
    pal: &Palette,
    wall: Option<&Wall>,
    pass: Pass,
) {
    let radius = (r.height * 0.09).min(if pal.new { 10.0 } else { 7.0 });
    let inner = Rectangle::new(
        Point::new(r.x + BEZEL, r.y + BEZEL),
        Size::new(r.width - 2.0 * BEZEL, r.height - 2.0 * BEZEL),
    );
    let mirror = s.state == ScreenState::Mirror;
    if pass == Pass::Under {
        if s.state == ScreenState::Off {
            return;
        }
        shadow(frame, r, radius, pal, 1.0);
        match wall {
            Some(w) => wall_in(frame, w, inner, if mirror { 0.45 } else { 1.0 }),
            None => frame.fill(
                &Path::rectangle(inner.position(), inner.size()),
                linear(
                    inner.position(),
                    Point::new(inner.x, inner.y + inner.height),
                    &[
                        (0.0, Color::from_rgb8(0x3A, 0x5F, 0x9E)),
                        (1.0, Color::from_rgb8(0x1E, 0x2B, 0x4A)),
                    ],
                ),
            ),
        }
        return;
    }
    if s.selected {
        frame.stroke(
            &rr(
                r.x - 3.5,
                r.y - 3.5,
                r.width + 7.0,
                r.height + 7.0,
                radius + 3.5,
            ),
            Stroke::default().with_color(pal.ring).with_width(2.4),
        );
    }
    if s.state == ScreenState::Off {
        let p = rr(
            r.x + 0.75,
            r.y + 0.75,
            r.width - 1.5,
            r.height - 1.5,
            radius,
        );
        frame.fill(&p, pal.well());
        frame.stroke(&p, dashed(1.5, alpha(pal.fg_subtle, 0.55), &[5.0, 4.0]));
        let c = r.center();
        let dy = if s.sub.is_some() { 7.0 } else { 0.0 };
        label(
            frame,
            s.label,
            Point::new(c.x, c.y - dy),
            10.5,
            pal.fg_subtle,
            Weight::Semibold,
            Horizontal::Center,
        );
        if let Some(sub) = s.sub {
            label(
                frame,
                sub,
                Point::new(c.x, c.y + 8.0),
                9.5,
                pal.fg_subtle,
                Weight::Normal,
                Horizontal::Center,
            );
        }
        return;
    }
    let mb = if s.main && !mirror {
        menu_bar_h(r)
    } else {
        0.0
    };
    if mb > 0.0 {
        menu_bar(frame, inner, mb, (radius - BEZEL).max(1.5), pal);
        if pal.new && inner.width > 120.0 {
            small_dock(frame, inner, pal);
        }
    }
    // The bezel: an even-odd ring that also covers the thumbnail's corners.
    let ring = Path::new(|b| {
        rr_in(b, r.x, r.y, r.width, r.height, radius);
        rr_in(
            b,
            inner.x,
            inner.y,
            inner.width,
            inner.height,
            (radius - BEZEL).max(1.5),
        );
    });
    frame.fill(
        &ring,
        Fill {
            rule: fill::Rule::EvenOdd,
            ..Fill::from(if pal.new {
                // The gap between a screen and the ring of the chosen one.
                pal.table()
            } else if mirror {
                alpha(pal.bezel(), 0.55)
            } else {
                pal.bezel()
            })
        },
    );
    let edge = rr(r.x + 0.5, r.y + 0.5, r.width - 1.0, r.height - 1.0, radius);
    if mirror {
        frame.stroke(&edge, dashed(1.5, pal.accent, &[5.0, 4.0]));
    } else if !pal.new {
        frame.stroke(
            &edge,
            Stroke::default().with_color(pal.rim()).with_width(1.0),
        );
    }
    if pal.new {
        name_plates(frame, inner, mb, s, pal);
        return;
    }
    // The name, on a numbered chip.
    let white = Color::WHITE;
    let (bd, ph) = (15.0, 19.0);
    let (px, py) = (inner.x + 6.0, inner.y + mb + 6.0);
    let w1 = text_w(s.label, 10.5, Weight::Semibold) + bd + 16.0;
    if w1 < inner.width - 8.0 {
        frame.fill(
            &rr(px, py, w1, ph, ph / 2.0),
            Color::from_rgba(0.0, 0.0, 0.0, 0.50),
        );
        frame.fill(
            &Path::circle(Point::new(px + ph / 2.0, py + ph / 2.0), bd / 2.0 - 1.0),
            Color::from_rgba(1.0, 1.0, 1.0, 0.92),
        );
        label(
            frame,
            &s.num.to_string(),
            Point::new(px + ph / 2.0, py + ph / 2.0 + 0.3),
            9.5,
            Color::from_rgb8(0x11, 0x11, 0x11),
            Weight::Bold,
            Horizontal::Center,
        );
        label(
            frame,
            s.label,
            Point::new(px + ph + 3.0, py + ph / 2.0),
            10.5,
            white,
            Weight::Semibold,
            Horizontal::Left,
        );
        if let Some(sub) = s.sub {
            let w2 = text_w(sub, 9.0, Weight::Normal) + 14.0;
            if w2 < inner.width - 8.0 && inner.height - mb > 50.0 {
                frame.fill(
                    &rr(px, py + ph + 4.0, w2, 15.0, 7.5),
                    Color::from_rgba(0.0, 0.0, 0.0, 0.42),
                );
                label(
                    frame,
                    sub,
                    Point::new(px + 7.0, py + ph + 11.5),
                    9.0,
                    alpha(white, 0.86),
                    Weight::Normal,
                    Horizontal::Left,
                );
            }
        }
    }
}

/// A phone stands, a tablet lies flat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Phone,
    Tablet,
}

/// The state glyph in a device's badge and before its status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Usb,
    Wifi,
    Pause,
    Off,
    Paired,
}

/// How a device's screen looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Face {
    /// Placed and live: its own gradient.
    Live,
    /// Off or never on the cable: grey and faded.
    Dim,
    /// A Sidecar screen now: it shows the desktop.
    Sidecar,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Device {
    pub kind: Kind,
    /// The panel in px, as the device reports it (`wm size`) or its model's.
    pub panel: (u32, u32),
    pub face: Face,
    pub glyph: Glyph,
    pub glyph_color: Color,
    /// What it sits on (a faded device is veiled with it).
    pub ground: Color,
    /// The badge's size against the body's (1: as drawn on the table; a
    /// device shrunk into the tray keeps its badge at its size).
    pub badge: f32,
}

/// The body's size and bezel: a phone 70 px tall, a tablet 92 px wide, the
/// screen in the panel's own proportion.
pub fn device_size(kind: Kind, panel: (u32, u32)) -> (Size, f32) {
    let (long, short) = (
        panel.0.max(panel.1).max(1) as f32,
        panel.0.min(panel.1).max(1) as f32,
    );
    match kind {
        Kind::Tablet => {
            let bz = 4.4;
            let sw = 92.0;
            (Size::new(sw + 2.0 * bz, sw * short / long + 2.0 * bz), bz)
        }
        Kind::Phone => {
            let bz = 1.9;
            let sh = 70.0;
            (Size::new(sh * short / long + 2.0 * bz, sh + 2.0 * bz), bz)
        }
    }
}

/// A 10 px glyph centred on `at`.
pub fn glyph(frame: &mut Frame<cosmic::Renderer>, g: Glyph, at: Point, c: Color) {
    let p = |x: f32, y: f32| Point::new(at.x + x, at.y + y);
    let s = Stroke::default()
        .with_color(c)
        .with_width(1.3)
        .with_line_cap(LineCap::Round);
    match g {
        Glyph::Usb => {
            let lines = Path::new(|b| {
                b.move_to(p(0.0, 4.5));
                b.line_to(p(0.0, -4.5));
                b.move_to(p(0.0, -4.5));
                b.line_to(p(-1.6, -2.5));
                b.move_to(p(0.0, -4.5));
                b.line_to(p(1.6, -2.5));
                b.move_to(p(0.0, 2.2));
                b.line_to(p(-3.0, 0.6));
                b.line_to(p(-3.0, -1.5));
                b.move_to(p(0.0, 1.0));
                b.line_to(p(3.0, -0.6));
                b.line_to(p(3.0, -2.0));
            });
            frame.stroke(&lines, s);
            frame.fill(&Path::circle(p(0.0, 4.6), 1.2), c);
        }
        Glyph::Wifi => {
            let y = 1.5;
            let arcs = Path::new(|b| {
                b.move_to(p(-4.6, y - 2.2));
                b.quadratic_curve_to(p(0.0, y - 6.6), p(4.6, y - 2.2));
                b.move_to(p(-2.9, y));
                b.quadratic_curve_to(p(0.0, y - 2.9), p(2.9, y));
            });
            frame.stroke(&arcs, s);
            frame.fill(&Path::circle(p(0.0, y + 2.3), 1.05), c);
        }
        Glyph::Pause => {
            frame.fill(&rr(at.x - 3.2, at.y - 4.0, 2.3, 8.0, 1.0), c);
            frame.fill(&rr(at.x + 0.9, at.y - 4.0, 2.3, 8.0, 1.0), c);
        }
        Glyph::Off => {
            // Open ring (gap on top) and the bar.
            let open = Path::new(|b| {
                let start = -std::f32::consts::FRAC_PI_4 - std::f32::consts::FRAC_PI_2
                    + std::f32::consts::PI * 2.0;
                let n = 14;
                for i in 0..=n {
                    let t = start - (i as f32 / n as f32) * (std::f32::consts::PI * 1.5);
                    let q = Point::new(at.x + 3.8 * t.cos(), at.y + 3.8 * t.sin());
                    if i == 0 { b.move_to(q) } else { b.line_to(q) }
                }
                b.move_to(p(0.0, -4.4));
                b.line_to(p(0.0, -0.6));
            });
            frame.stroke(&open, s);
        }
        Glyph::Paired => {
            let link = Path::new(|b| {
                b.move_to(p(-1.6, 1.6));
                b.line_to(p(1.6, -1.6));
                // Two rounded links.
                b.move_to(p(-1.0, -2.6));
                b.line_to(p(0.2, -3.8));
                b.quadratic_curve_to(p(1.9, -5.5), p(3.6, -3.8));
                b.quadratic_curve_to(p(5.3, -2.1), p(3.6, -0.4));
                b.line_to(p(2.4, 0.8));
                b.move_to(p(1.0, 2.6));
                b.line_to(p(-0.2, 3.8));
                b.quadratic_curve_to(p(-1.9, 5.5), p(-3.6, 3.8));
                b.quadratic_curve_to(p(-5.3, 2.1), p(-3.6, 0.4));
                b.line_to(p(-2.4, -0.8));
            });
            frame.stroke(&link, s);
        }
    }
}

/// A device centred on `c`: body, side buttons, screen, camera, glare and
/// the state badge on its top right corner.
pub fn device(
    frame: &mut Frame<cosmic::Renderer>,
    c: Point,
    d: &Device,
    pal: &Palette,
    wall: Option<&Wall>,
    selected: bool,
    held: bool,
    pass: Pass,
) {
    let (sz, bz) = device_size(d.kind, d.panel);
    let (x, y) = (c.x - sz.width / 2.0, c.y - sz.height / 2.0);
    let dim = d.face == Face::Dim && !held;
    let radius = match d.kind {
        Kind::Tablet => 6.0,
        Kind::Phone => sz.width * 0.17,
    };
    let sr = Rectangle::new(
        Point::new(x + bz, y + bz),
        Size::new(sz.width - 2.0 * bz, sz.height - 2.0 * bz),
    );
    let srad = (radius - bz).max(1.5);
    // In Sidecar it shows the desktop: the thumbnail goes under, and what is
    // drawn over it leaves the rounded screen open.
    let desktop = if d.face == Face::Sidecar { wall } else { None };
    if pass == Pass::Under {
        if let Some(w) = desktop {
            wall_in(frame, w, sr, 1.0);
        }
        return;
    }
    let open = |b: &mut path::Builder| {
        if desktop.is_some() {
            rr_in(b, sr.x, sr.y, sr.width, sr.height, srad);
        }
    };
    let even_odd = |c: Color| Fill {
        rule: fill::Rule::EvenOdd,
        ..Fill::from(c)
    };
    for (o, a) in [(5.0, 0.05), (2.5, 0.08), (1.0, 0.10)] {
        let a = if held { a * 1.6 } else { a };
        let p = Path::new(|b| {
            rr_in(
                b,
                x - o / 2.0,
                y + o * 0.6,
                sz.width + o,
                sz.height + o,
                radius + o / 2.0,
            );
            open(b);
        });
        frame.fill(&p, even_odd(Color::from_rgba(0.0, 0.0, 0.0, a)));
    }
    if selected {
        frame.stroke(
            &rr(
                x - 3.5,
                y - 3.5,
                sz.width + 7.0,
                sz.height + 7.0,
                radius + 3.5,
            ),
            Stroke::default().with_color(pal.accent).with_width(2.0),
        );
    }
    // Side buttons.
    match d.kind {
        Kind::Phone => {
            let b = Color::from_rgb8(0x3A, 0x3C, 0x42);
            frame.fill(
                &rr(
                    x + sz.width - 0.3,
                    y + sz.height * 0.20,
                    1.2,
                    sz.height * 0.13,
                    0.6,
                ),
                b,
            );
            frame.fill(
                &rr(
                    x + sz.width - 0.3,
                    y + sz.height * 0.37,
                    1.2,
                    sz.height * 0.07,
                    0.6,
                ),
                b,
            );
        }
        Kind::Tablet => {
            let b = Color::from_rgb8(0x6B, 0x6E, 0x75);
            frame.fill(
                &rr(x + sz.width * 0.12, y - 0.9, sz.width * 0.10, 1.3, 0.6),
                b,
            );
            frame.fill(
                &rr(x + sz.width * 0.25, y - 0.9, sz.width * 0.05, 1.3, 0.6),
                b,
            );
        }
    }
    // The body.
    let body = Path::new(|b| {
        rr_in(b, x, y, sz.width, sz.height, radius);
        open(b);
    });
    let (top, bottom) = match d.kind {
        Kind::Tablet => (
            Color::from_rgb8(0x4A, 0x4D, 0x55),
            Color::from_rgb8(0x25, 0x27, 0x2C),
        ),
        Kind::Phone => (
            Color::from_rgb8(0x3C, 0x3F, 0x46),
            Color::from_rgb8(0x1B, 0x1C, 0x20),
        ),
    };
    let shade = linear(
        Point::new(x, y),
        Point::new(x + sz.width, y + sz.height),
        &[(0.0, top), (1.0, bottom)],
    );
    frame.fill(
        &body,
        Fill {
            rule: fill::Rule::EvenOdd,
            ..shade
        },
    );
    frame.stroke(
        &rr(
            x + 0.5,
            y + 0.5,
            sz.width - 1.0,
            sz.height - 1.0,
            radius - 0.5,
        ),
        Stroke::default()
            .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.22))
            .with_width(1.0),
    );
    // The screen.
    let glass = rr(sr.x, sr.y, sr.width, sr.height, srad);
    let to = Point::new(sr.x + sr.width * 0.6, sr.y + sr.height);
    match (d.face, desktop) {
        (_, Some(_)) => {}
        _ if dim => frame.fill(
            &glass,
            linear(
                sr.position(),
                to,
                &[
                    (0.0, Color::from_rgb8(0x34, 0x36, 0x3C)),
                    (1.0, Color::from_rgb8(0x20, 0x21, 0x26)),
                ],
            ),
        ),
        _ => {
            let stops: &[(f32, Color)] = match d.kind {
                Kind::Tablet => &[
                    (0.0, Color::from_rgb8(0x1F, 0x6F, 0x8B)),
                    (0.55, Color::from_rgb8(0x2B, 0x5B, 0xB8)),
                    (1.0, Color::from_rgb8(0x4B, 0x3B, 0xA6)),
                ],
                Kind::Phone => &[
                    (0.0, Color::from_rgb8(0x2D, 0x3A, 0x8C)),
                    (0.6, Color::from_rgb8(0x5B, 0x3A, 0xA8)),
                    (1.0, Color::from_rgb8(0xB0, 0x4A, 0x8A)),
                ],
            };
            frame.fill(&glass, linear(sr.position(), to, stops));
            frame.fill(
                &glass,
                linear(
                    sr.position(),
                    Point::new(sr.x + sr.width, sr.y + sr.height),
                    &[
                        (0.0, Color::from_rgba(1.0, 1.0, 1.0, 0.20)),
                        (0.45, Color::from_rgba(1.0, 1.0, 1.0, 0.0)),
                    ],
                ),
            );
        }
    }
    // The camera.
    match d.kind {
        Kind::Phone => {
            let cam = Path::circle(Point::new(c.x, sr.y + 3.4), 1.35);
            frame.fill(&cam, Color::from_rgb8(0x08, 0x08, 0x0A));
            frame.stroke(
                &cam,
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.18))
                    .with_width(0.6),
            );
        }
        Kind::Tablet => frame.fill(
            &Path::circle(Point::new(c.x, y + bz / 2.0), 0.95),
            Color::from_rgb8(0x0B, 0x0B, 0x0D),
        ),
    }
    // The badge.
    let b = Point::new(x + sz.width - 1.0, y + 1.0);
    let badge = |frame: &mut Frame<cosmic::Renderer>, b: Point| {
        let disc = Path::circle(b, 8.0);
        frame.fill(&disc, pal.card);
        frame.stroke(
            &disc,
            Stroke::default().with_color(pal.card_edge).with_width(1.0),
        );
        glyph(frame, d.glyph, b, d.glyph_color);
    };
    if d.badge == 1.0 {
        badge(frame, b);
    } else {
        frame.with_save(|f| {
            f.translate(Vector::new(b.x, b.y));
            f.scale(d.badge);
            badge(f, Point::ORIGIN);
        });
    }
    // Off: the whole device at 72 %, as one layer would be. Drawn whole and
    // then veiled with what it sits on (`.72·device + .28·ground`) over the
    // union of its parts (one winding, non-zero), nothing counts twice.
    if dim {
        let veil = Path::new(|p| {
            rr_in(
                p,
                x - 2.5,
                y + 3.0,
                sz.width + 5.0,
                sz.height + 5.0,
                radius + 2.5,
            );
            rr_in(p, x, y, sz.width, sz.height, radius);
            let r = 8.6 * d.badge;
            rr_in(p, b.x - r, b.y - r, 2.0 * r, 2.0 * r, r);
            match d.kind {
                Kind::Phone => rr_in(
                    p,
                    x + sz.width - 0.5,
                    y + sz.height * 0.20,
                    1.6,
                    sz.height * 0.30,
                    0.6,
                ),
                Kind::Tablet => rr_in(p, x + sz.width * 0.12, y - 1.1, sz.width * 0.18, 1.6, 0.6),
            }
        });
        frame.fill(&veil, alpha(d.ground, 0.28));
    }
}

/// `s` as it fits in `max_w` px at `px`: whole, or cut with «…».
pub fn fit(s: &str, px: f32, weight: Weight, max_w: f32) -> String {
    if text_w(s, px, weight) <= max_w {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    // The longest start that fits with the «…» (the width grows with it).
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let cut: String = chars[..mid].iter().collect::<String>().trim_end().to_string() + "…";
        if text_w(&cut, px, weight) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo].iter().collect::<String>().trim_end().to_string() + "…"
}

/// How wide the card under a device is.
pub fn label_width(name: &str, status: &str) -> f32 {
    text_w(name, 11.0, Weight::Semibold).max(text_w(status, 10.0, Weight::Normal) + 14.0) + 16.0
}

/// The name and status under a device, on a small card.
pub fn device_label(
    frame: &mut Frame<cosmic::Renderer>,
    cx: f32,
    top: f32,
    name: &str,
    status: &str,
    g: Glyph,
    gc: Color,
    pal: &Palette,
) {
    {
        let w = label_width(name, status);
        let card = rr(cx - w / 2.0, top - 3.0, w, 33.0, 8.0);
        frame.fill(&card, pal.card);
        frame.stroke(
            &card,
            Stroke::default().with_color(pal.card_edge).with_width(1.0),
        );
    }
    label(
        frame,
        name,
        Point::new(cx, top + 6.0),
        11.0,
        pal.fg,
        Weight::Semibold,
        Horizontal::Center,
    );
    let w = text_w(status, 10.0, Weight::Normal);
    glyph(frame, g, Point::new(cx - w / 2.0 - 6.0, top + 20.0), gc);
    label(
        frame,
        status,
        Point::new(cx + 7.0, top + 20.0),
        10.0,
        pal.fg_subtle,
        Weight::Normal,
        Horizontal::Center,
    );
}

/// How a stretch's capsule is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    On,
    /// Paused (Sidecar) or turned off: grey and dashed.
    Paused,
    /// Where a held capsule or device would land.
    Ghost,
    /// A free edge in «＋ área».
    Slot,
}

/// The capsule from `p` to `q` (already set off the edge).
pub fn capsule(frame: &mut Frame<cosmic::Renderer>, p: Point, q: Point, cap: Cap, pal: &Palette) {
    let line = Path::line(p, q);
    match cap {
        Cap::Paused => frame.stroke(&line, dashed(3.4, alpha(pal.fg_subtle, 0.75), &[4.0, 4.0])),
        Cap::Ghost => frame.stroke(&line, round(6.0, alpha(pal.accent, 0.55))),
        Cap::Slot => frame.stroke(&line, dashed(2.2, alpha(pal.accent, 0.65), &[3.0, 4.0])),
        Cap::On => {
            for (w, a) in [(13.0, 0.06), (9.0, 0.10), (6.5, 0.16)] {
                frame.stroke(&line, round(w, alpha(pal.accent, a)));
            }
            frame.stroke(&line, round(4.4, pal.accent));
        }
    }
}

/// A handle on a capsule's end.
pub fn handle(frame: &mut Frame<cosmic::Renderer>, at: Point, r: f32, pal: &Palette) {
    frame.fill(
        &Path::circle(Point::new(at.x, at.y + 0.6), r + 1.0),
        Color::from_rgba(0.0, 0.0, 0.0, 0.16),
    );
    let disc = Path::circle(at, r);
    frame.fill(&disc, Color::WHITE);
    frame.stroke(
        &disc,
        Stroke::default().with_color(pal.accent).with_width(1.6),
    );
}

/// The × that removes a stretch.
pub fn close(frame: &mut Frame<cosmic::Renderer>, at: Point, pal: &Palette) {
    frame.fill(
        &Path::circle(Point::new(at.x, at.y + 0.6), 8.6),
        Color::from_rgba(0.0, 0.0, 0.0, 0.18),
    );
    let disc = Path::circle(at, 8.0);
    frame.fill(
        &disc,
        if pal.dark {
            Color::from_rgb8(0x3A, 0x3D, 0x46)
        } else {
            Color::WHITE
        },
    );
    frame.stroke(
        &disc,
        Stroke::default().with_color(pal.card_edge).with_width(1.0),
    );
    let x = Path::new(|b| {
        b.move_to(Point::new(at.x - 2.6, at.y - 2.6));
        b.line_to(Point::new(at.x + 2.6, at.y + 2.6));
        b.move_to(Point::new(at.x + 2.6, at.y - 2.6));
        b.line_to(Point::new(at.x - 2.6, at.y + 2.6));
    });
    frame.stroke(&x, round(1.5, pal.fg));
}

/// A pill button drawn in the canvas («＋ área»).
pub fn pill(frame: &mut Frame<cosmic::Renderer>, r: Rectangle, text: &str, pal: &Palette) {
    frame.fill(
        &rr(r.x, r.y + 0.8, r.width, r.height, r.height / 2.0),
        Color::from_rgba(0.0, 0.0, 0.0, 0.15),
    );
    frame.fill(&rr(r.x, r.y, r.width, r.height, r.height / 2.0), pal.accent);
    label(
        frame,
        text,
        r.center(),
        11.0,
        Color::WHITE,
        Weight::Semibold,
        Horizontal::Center,
    );
}

/// A puller on a selected device's side: drag it to another edge.
pub fn puller(frame: &mut Frame<cosmic::Renderer>, at: Point, pal: &Palette) {
    let disc = Path::circle(at, 4.0);
    frame.fill(&disc, pal.card);
    frame.stroke(
        &disc,
        Stroke::default().with_color(pal.accent).with_width(1.6),
    );
    frame.fill(&Path::circle(at, 1.6), pal.accent);
}

/// The point of `r` nearest to `p`.
pub fn nearest_on(r: Rectangle, p: Point) -> Point {
    Point::new(
        p.x.clamp(r.x, r.x + r.width),
        p.y.clamp(r.y, r.y + r.height),
    )
}

/// The bridge from a capsule `(p, q)` facing `normal` to the device in
/// `dev`: a gradient band, strong at the edge and fading at the device.
pub fn bridge(
    frame: &mut Frame<cosmic::Renderer>,
    p: Point,
    q: Point,
    normal: Vector,
    dev: Rectangle,
    paused: bool,
    pal: &Palette,
) {
    let m = Point::new((p.x + q.x) / 2.0, (p.y + q.y) / 2.0);
    let e = nearest_on(
        dev,
        Point::new(m.x + normal.x * 40.0, m.y + normal.y * 40.0),
    );
    if (e.x - m.x).hypot(e.y - m.y) < 10.0 {
        return;
    }
    let col = if paused { pal.fg_subtle } else { pal.accent };
    let vertical_side = (e.x - dev.x).abs() < 0.5 || (e.x - (dev.x + dev.width)).abs() < 0.5;
    let c = dev.center();
    let (e1, e2) = if vertical_side {
        let half = dev.height * 0.32;
        (Point::new(e.x, c.y - half), Point::new(e.x, c.y + half))
    } else {
        let half = dev.width * 0.32;
        (Point::new(c.x - half, e.y), Point::new(c.x + half, e.y))
    };
    let d = |u: Point, v: Point| (u.x - v.x).hypot(u.y - v.y);
    let (f1, f2) = if d(p, e1) + d(q, e2) <= d(p, e2) + d(q, e1) {
        (e1, e2)
    } else {
        (e2, e1)
    };
    let k1 = Point::new(
        (p.x + f1.x) / 2.0 + normal.x * 8.0,
        (p.y + f1.y) / 2.0 + normal.y * 8.0,
    );
    let k2 = Point::new(
        (q.x + f2.x) / 2.0 + normal.x * 8.0,
        (q.y + f2.y) / 2.0 + normal.y * 8.0,
    );
    let band = Path::new(|b| {
        b.move_to(p);
        b.quadratic_curve_to(k1, f1);
        b.line_to(f2);
        b.quadratic_curve_to(k2, q);
        b.close();
    });
    let (a0, a1) = if paused { (0.10, 0.04) } else { (0.26, 0.07) };
    frame.fill(
        &band,
        linear(m, e, &[(0.0, alpha(col, a0)), (1.0, alpha(col, a1))]),
    );
}

/// A screen's name from its EDID: «Tela integrada» for a laptop panel, the
/// model (with the maker when the model does not say it) for the rest, and
/// «Tela externa» when the EDID names nothing (adapters, unknown panels).
pub fn screen_name(connector: &str, make: &str, model: &str, pt: bool) -> String {
    let c = connector.to_ascii_lowercase();
    if c.starts_with("edp") || c.starts_with("lvds") || c.starts_with("dsi") {
        return if pt {
            "Tela integrada"
        } else {
            "Built-in Display"
        }
        .into();
    }
    let model = model.trim();
    let named = !model.is_empty()
        && !model.eq_ignore_ascii_case("unknown")
        && !(model.starts_with("0x") || model.chars().all(|ch| ch.is_ascii_hexdigit()));
    if !named {
        return if pt {
            "Tela externa"
        } else {
            "External Display"
        }
        .into();
    }
    let model = pretty(model);
    let brand = brand(make);
    if brand.is_empty() {
        return model;
    }
    // «DELL U2723QE» → «Dell U2723QE»: the brand as it spells itself.
    let first = model.split_whitespace().next().unwrap_or("");
    if first.eq_ignore_ascii_case(&brand) {
        format!("{brand}{}", &model[first.len()..])
    } else if model.to_lowercase().starts_with(&brand.to_lowercase()) {
        model
    } else {
        format!("{brand} {model}")
    }
}

/// The short brand of an EDID maker («LG Electronics» → «LG»).
fn brand(make: &str) -> String {
    let make = make.trim();
    if make.is_empty() || make.eq_ignore_ascii_case("unknown") {
        return String::new();
    }
    const KNOWN: &[(&str, &str)] = &[
        ("lg", "LG"),
        ("goldstar", "LG"),
        ("samsung", "Samsung"),
        ("dell", "Dell"),
        ("lenovo", "Lenovo"),
        ("hewlett", "HP"),
        ("hp ", "HP"),
        ("asus", "ASUS"),
        ("acer", "Acer"),
        ("benq", "BenQ"),
        ("philips", "Philips"),
        ("aoc", "AOC"),
        ("viewsonic", "ViewSonic"),
        ("apple", "Apple"),
        ("sony", "Sony"),
        ("microstep", "MSI"),
        ("msi", "MSI"),
        ("gigabyte", "Gigabyte"),
        ("iiyama", "iiyama"),
        ("eizo", "EIZO"),
        ("xiaomi", "Xiaomi"),
    ];
    let l = make.to_lowercase();
    if let Some((_, b)) = KNOWN.iter().find(|(k, _)| l.starts_with(k)) {
        return (*b).into();
    }
    // Unknown: the maker without its company words («Red Hat, Inc.» → «Red Hat»).
    const CORPORATE: &[&str] = &[
        "inc",
        "inc.",
        "corp",
        "corp.",
        "corporation",
        "co",
        "co.",
        "ltd",
        "ltd.",
        "limited",
        "company",
        "group",
        "gmbh",
        "llc",
        "s.a.",
        "ag",
        "electronics",
        "semiconductor",
        "technology",
        "technologies",
        "international",
    ];
    let make = make.split(',').next().unwrap_or("");
    let words: Vec<&str> = make.split_whitespace().collect();
    let keep = words
        .iter()
        .rposition(|w| !CORPORATE.contains(&w.to_lowercase().as_str()))
        .map_or(0, |i| i + 1);
    words[..keep].join(" ")
}

/// «LG ULTRAFINE» → «LG UltraFine»: shouting words get a title case (a few
/// known lines keep their own), short ones (brands, codes) stay.
fn pretty(model: &str) -> String {
    const LINES: &[(&str, &str)] = &[
        ("ULTRAFINE", "UltraFine"),
        ("ULTRAGEAR", "UltraGear"),
        ("ULTRAWIDE", "UltraWide"),
        ("ULTRASHARP", "UltraSharp"),
        ("PROART", "ProArt"),
        ("ODYSSEY", "Odyssey"),
        ("THINKVISION", "ThinkVision"),
    ];
    model
        .split_whitespace()
        .map(|w| {
            if let Some((_, nice)) = LINES.iter().find(|(k, _)| w.eq_ignore_ascii_case(k)) {
                return (*nice).to_string();
            }
            // Up to four capitals is an acronym (QEMU, ASUS): it stays.
            let letters = w.chars().filter(|c| c.is_alphabetic()).count();
            if letters > 4
                && w.chars().all(|c| !c.is_lowercase())
                && !w.chars().any(|c| c.is_ascii_digit())
            {
                let mut cs = w.chars();
                cs.next()
                    .map(|f| f.to_string() + &cs.as_str().to_lowercase())
                    .unwrap_or_default()
            } else {
                w.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_is_cut_to_fit() {
        let name = "S22 Ultra de Gabriel Fabian";
        let cut = fit(name, 11.5, Weight::Semibold, 120.0);
        assert!(cut.ends_with('…') && cut.len() < name.len(), "{cut}");
        assert!(text_w(&cut, 11.5, Weight::Semibold) <= 120.0);
        assert_eq!(fit("Galaxy S22", 11.5, Weight::Semibold, 120.0), "Galaxy S22");
    }

    /// The thumbnail of a screen `w`×`h`, as `screen` makes it: the inner
    /// rectangle, the menu bar's height and its corner.
    fn bar_of(w: f32, h: f32, scale: f32) -> Option<MenuBar> {
        let r = Rectangle::new(Point::new(10.25, 20.75), Size::new(w, h));
        let inner = Rectangle::new(
            Point::new(r.x + BEZEL, r.y + BEZEL),
            Size::new(r.width - 2.0 * BEZEL, r.height - 2.0 * BEZEL),
        );
        let radius = (r.height * 0.09).min(7.0);
        menu_bar_geometry(inner, menu_bar_h(r), (radius - BEZEL).max(1.5), scale)
    }

    #[test]
    fn the_menu_bar_stays_inside_its_screen_at_any_size() {
        for scale in [1.0, 1.25, 1.5, 1.6, 2.0] {
            for w in [0.0, 1.0, 5.2, 5.3, 6.0, 8.0, 20.0, 59.0, 61.0, 240.0] {
                for h in [0.0, 1.0, 5.2, 5.6, 6.0, 8.2, 12.0, 60.0, 103.0, 160.0] {
                    let (iw, ih) = (w - 2.0 * BEZEL, h - 2.0 * BEZEL);
                    let Some(g) = bar_of(w, h, scale) else {
                        assert!(iw <= 0.0 || ih < 1.0 / scale, "no bar in {w}×{h} at {scale}");
                        continue;
                    };
                    let (y, x) = (20.75 + BEZEL, 10.25 + BEZEL);
                    assert!(iw > 0.0 && g.radius >= 0.0 && g.radius <= iw / 2.0, "{w}×{h} at {scale}: {g:?}");
                    assert!(g.foot >= y + g.px - 1e-4 && g.foot <= y + ih + 1e-4, "{w}×{h} at {scale}: {g:?}");
                    if let Some((xs, cy, d)) = g.dots {
                        for cx in xs {
                            assert!(cx - d >= x && cx + d <= x + iw, "{w}×{h} at {scale}: {g:?}");
                        }
                        assert!(cy - d >= y && cy + d <= g.foot - g.px + 1e-4, "{w}×{h} at {scale}: {g:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_menu_bar_foot_is_on_a_whole_physical_row() {
        for scale in [1.0, 1.25, 1.5, 1.6, 2.0] {
            let g = bar_of(240.0, 150.0, scale).expect("a bar on a normal screen");
            let row = g.foot * scale;
            assert!((row - row.round()).abs() < 1e-3, "foot {} at {scale}", g.foot);
            assert!(g.dots.is_some());
        }
    }

    #[test]
    fn screens_are_named_from_the_edid() {
        assert_eq!(
            screen_name("Virtual-1", "Red Hat, Inc.", "QEMU Monitor", true),
            "Red Hat QEMU Monitor"
        );
        assert_eq!(brand("Acme Display Technologies Co., Ltd."), "Acme Display");
        assert_eq!(
            screen_name("eDP-1", "Lenovo Group Limited", "0x403D", true),
            "Tela integrada"
        );
        assert_eq!(screen_name("eDP-1", "", "", false), "Built-in Display");
        assert_eq!(
            screen_name("HDMI-A-1", "LG Electronics", "LG ULTRAFINE", true),
            "LG UltraFine"
        );
        assert_eq!(
            screen_name("HDMI-A-1", "Samsung Electric Company", "U28E590", true),
            "Samsung U28E590"
        );
        assert_eq!(
            screen_name("DP-2", "Realtek Semiconductor Corp.", "Unknown", true),
            "Tela externa"
        );
        assert_eq!(screen_name("DP-2", "", "", false), "External Display");
        assert_eq!(
            screen_name("DP-1", "Dell Inc.", "DELL U2723QE", true),
            "Dell U2723QE"
        );
    }

    #[test]
    fn rasterized_edges_are_smooth() {
        // A 7 px rounded corner at 1.6x: tiny-skia's coverage gives many
        // partial alphas (MSAA x4 gave 3, no AA none).
        let (pixels, width, height) = rasterize(Size::new(40.0, 30.0), 1.6, &|f: &mut Frame<cosmic::Renderer>, pass| {
            if pass == Pass::Under {
                f.fill(&rr(2.0, 2.0, 30.0, 20.0, 7.0), Color::WHITE);
            }
        })
        .expect("tiny-skia renderer");
        assert_eq!((width, height), (64, 48));
        let partial: std::collections::BTreeSet<u8> = pixels.chunks_exact(4).map(|p| p[3]).filter(|a| (1..255).contains(a)).collect();
        assert!(partial.len() >= 12, "only {} partial alphas", partial.len());
        // Straight alpha: an edge pixel of opaque white stays white.
        assert!(pixels.chunks_exact(4).filter(|p| (1..255).contains(&p[3])).all(|p| p[0] >= 250 && p[1] >= 250 && p[2] >= 250));
    }

    #[test]
    fn strips_stay_under_the_sync_upload_and_tile_the_image() {
        // The Universal Control scene at 1.6x: 3.1 MB whole.
        let (pw, ph, scale) = (1406u32, 560u32, 1.6f32);
        let px: Vec<u8> = (0..pw * ph * 4).map(|i| (i % 251) as u8).collect();
        let strips = strips(&px, pw, ph, scale);
        assert!(strips.len() >= 2);
        let mut next = 0u32;
        let mut joined = Vec::new();
        for (handle, at) in &strips {
            let image::Handle::Rgba { width, height, pixels, .. } = handle else { panic!("rgba handle") };
            assert!(pixels.len() < 2 * 1024 * 1024);
            assert_eq!(*width, pw);
            // On whole physical rows, one after the other.
            assert_eq!((at.y * scale).round() as u32, next);
            assert_eq!((at.height * scale).round() as u32, *height);
            next += height;
            joined.extend_from_slice(pixels);
        }
        assert_eq!(next, ph);
        assert!(joined == px);
    }

    #[test]
    fn a_raster_lets_its_images_go() {
        let raster = Raster::<u8>::default();
        let (px, pw, ph) = (vec![255u8; 4 * 8 * 8], 8, 8);
        let strips = strips(&px, pw, ph, 1.0);
        let ids: Vec<ImageId> = strips.iter().map(|(h, _)| h.id()).collect();
        lock(&HELD).extend(ids.iter().copied());
        let generation = GENERATION.load(Ordering::Relaxed);
        *raster.last.borrow_mut() = Some(Shot { key: 1, size: Size::new(8.0, 8.0), scale: 1.0, generation, strips });
        drop(raster);
        let stale = stale_images();
        assert!(ids.iter().all(|id| stale.contains(id)));
        assert!(!lock(&HELD).iter().any(|id| ids.contains(id)));
    }

    #[test]
    fn unpremultiplies() {
        let mut px = vec![64, 32, 0, 128, 10, 20, 30, 255, 0, 0, 0, 0];
        unpremultiply(&mut px);
        assert_eq!(px, vec![128, 64, 0, 128, 10, 20, 30, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn panels_keep_their_proportion() {
        let (s22, bz) = device_size(Kind::Phone, (1440, 3088));
        let screen = (s22.width - 2.0 * bz) / (s22.height - 2.0 * bz);
        assert!((screen - 1440.0 / 3088.0).abs() < 1e-3, "{screen}");
        let (tab, bz) = device_size(Kind::Tablet, (2560, 1600));
        let screen = (tab.width - 2.0 * bz) / (tab.height - 2.0 * bz);
        assert!((screen - 1.6).abs() < 1e-3, "{screen}");
    }
}
