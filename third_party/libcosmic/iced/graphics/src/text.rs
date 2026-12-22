//! Draw text.
pub mod cache;
pub mod editor;
pub mod paragraph;

pub use cache::Cache;
pub use editor::Editor;
pub use paragraph::Paragraph;

pub use cosmic_text;

use crate::core::alignment;
use crate::core::font::{self, Font};
use crate::core::text::{Alignment, Shaping, Wrapping};
use crate::core::{Color, Pixels, Point, Rectangle, Size, Transformation};

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::thread::JoinHandle;

/// A text primitive.
#[derive(Debug, Clone, PartialEq)]
pub enum Text {
    /// A paragraph.
    #[allow(missing_docs)]
    Paragraph {
        paragraph: paragraph::Weak,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
        transformation: Transformation,
    },
    /// An editor.
    #[allow(missing_docs)]
    Editor {
        editor: editor::Weak,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
        transformation: Transformation,
    },
    /// Some cached text.
    Cached {
        /// The contents of the text.
        content: String,
        /// The bounds of the text.
        bounds: Rectangle,
        /// The color of the text.
        color: Color,
        /// The size of the text in logical pixels.
        size: Pixels,
        /// The line height of the text.
        line_height: Pixels,
        /// The font of the text.
        font: Font,
        /// The horizontal alignment of the text.
        align_x: Alignment,
        /// The vertical alignment of the text.
        align_y: alignment::Vertical,
        /// The shaping strategy of the text.
        shaping: Shaping,
        /// The clip bounds of the text.
        clip_bounds: Rectangle,
    },
    /// Some raw text.
    #[allow(missing_docs)]
    Raw {
        raw: Raw,
        transformation: Transformation,
    },
}

impl Text {
    /// Returns the visible bounds of the [`Text`].
    pub fn visible_bounds(&self) -> Option<Rectangle> {
        match self {
            Text::Paragraph {
                position,
                paragraph,
                clip_bounds,
                transformation,
                ..
            } => Rectangle::new(*position, paragraph.min_bounds)
                .intersection(clip_bounds)
                .map(|bounds| bounds * *transformation),
            Text::Editor {
                editor,
                position,
                clip_bounds,
                transformation,
                ..
            } => Rectangle::new(*position, editor.bounds)
                .intersection(clip_bounds)
                .map(|bounds| bounds * *transformation),
            Text::Cached {
                bounds,
                clip_bounds,
                align_y,
                ..
            } => {
                // XX Must account for alignment...
                // Is this really how it should be handled though?
                let mut bounds = *bounds;
                match align_y {
                    alignment::Vertical::Center => {
                        bounds.y -= bounds.height / 2.;
                    }
                    alignment::Vertical::Bottom => {
                        bounds.y -= bounds.height;
                    }
                    _ => {}
                };
                bounds.intersection(clip_bounds)
            }
            Text::Raw { raw, .. } => Some(raw.clip_bounds),
        }
    }
}

/// The regular variant of the [Fira Sans] font.
///
/// It is loaded as part of the default fonts when the `fira-sans`
/// feature is enabled.
///
/// [Fira Sans]: https://mozilla.github.io/Fira/
#[cfg(feature = "fira-sans")]
pub const FIRA_SANS_REGULAR: &[u8] =
    include_bytes!("../fonts/FiraSans-Regular.ttf").as_slice();

static FONT_SYSTEM: OnceLock<RwLock<FontSystem>> = OnceLock::new();
static PRELOAD_FONTS: OnceLock<&'static [&'static [u8]]> = OnceLock::new();
static PRELOAD_THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// Guard that joins the background font-preload thread on drop so a short-lived
/// process does not exit while the face cache is still being written.
pub struct FinishPreload;

impl Drop for FinishPreload {
    fn drop(&mut self) {
        if let Ok(mut guard) = PRELOAD_THREAD.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

/// Starts initializing the global [`FontSystem`] on a background thread with
/// `extra_fonts` included atomically in the initial database.
///
/// Any caller that reaches [`font_system`] before the background thread
/// finishes blocks on the `OnceLock` until both system fonts and `extra_fonts`
/// are ready, so text is never shaped with a partial font database.
pub fn preload_fonts_async(extra_fonts: &'static [&'static [u8]]) {
    let installed_before_init =
        PRELOAD_FONTS.set(extra_fonts).is_ok() && FONT_SYSTEM.get().is_none();

    if installed_before_init {
        if let Ok(mut guard) = PRELOAD_THREAD.lock() {
            if guard.is_none() {
                if let Ok(handle) = std::thread::Builder::new()
                    .name("font-preload".into())
                    .spawn(|| {
                        let _ = font_system();
                    })
                {
                    *guard = Some(handle);
                }
            }
        }
    } else {
        // `font_system()` was already initialized before `preload_fonts_async`
        // (e.g. an app touched `font_system()` in `main()` before `run()`):
        // ensure `extra_fonts` are still loaded.
        let mut fs = font_system().write().unwrap();
        for &font in extra_fonts {
            fs.load_font(Cow::Borrowed(font));
        }
    }
}

/// Returns the global [`FontSystem`].
pub fn font_system() -> &'static RwLock<FontSystem> {
    FONT_SYSTEM.get_or_init(|| {
        let extra = PRELOAD_FONTS.get().copied().unwrap_or(&[]);
        let mut sources = Vec::with_capacity(2 + extra.len());
        sources.push(cosmic_text::fontdb::Source::Binary(Arc::new(
            include_bytes!("../fonts/Iced-Icons.ttf").as_slice(),
        )));
        #[cfg(feature = "fira-sans")]
        sources.push(cosmic_text::fontdb::Source::Binary(Arc::new(
            include_bytes!("../fonts/FiraSans-Regular.ttf").as_slice(),
        )));

        let mut loaded_fonts = HashSet::with_capacity(extra.len());
        for &bytes in extra {
            let _ = loaded_fonts.insert(bytes.as_ptr() as usize);
            sources.push(cosmic_text::fontdb::Source::Binary(Arc::new(bytes)));
        }

        RwLock::new(FontSystem {
            raw: cosmic_text::FontSystem::new_with_fonts(sources),
            loaded_fonts,
            version: Version::default(),
        })
    })
}

/// A set of system fonts.
pub struct FontSystem {
    raw: cosmic_text::FontSystem,
    loaded_fonts: HashSet<usize>,
    version: Version,
}

impl FontSystem {
    /// Returns the raw [`cosmic_text::FontSystem`].
    pub fn raw(&mut self) -> &mut cosmic_text::FontSystem {
        &mut self.raw
    }

    /// Returns a reference to the underlying [`fontdb::Database`].
    ///
    /// Unlike going through [`raw`](Self::raw) and `db_mut`, this does not
    /// clear `cosmic-text`'s internal font-match cache.
    pub fn db(&self) -> &cosmic_text::fontdb::Database {
        self.raw.db()
    }

    /// Loads a font from its bytes.
    pub fn load_font(&mut self, bytes: Cow<'static, [u8]>) {
        if let Cow::Borrowed(bytes) = bytes {
            let address = bytes.as_ptr() as usize;

            if !self.loaded_fonts.insert(address) {
                return;
            }
        }

        let source = match bytes {
            Cow::Borrowed(bytes) => cosmic_text::fontdb::Source::Binary(Arc::new(bytes)),
            Cow::Owned(bytes) => cosmic_text::fontdb::Source::Binary(Arc::new(bytes)),
        };
        let _ = self.raw.db_mut().load_font_source(source);

        self.version = Version(self.version.0 + 1);
    }

    /// Returns the current [`Version`] of the [`FontSystem`].
    ///
    /// Loading a font will increase the version of a [`FontSystem`].
    pub fn version(&self) -> Version {
        self.version
    }
}

/// A version number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Version(u32);

/// A weak reference to a [`cosmic_text::Buffer`] that can be drawn.
#[derive(Debug, Clone)]
pub struct Raw {
    /// A weak reference to a [`cosmic_text::Buffer`].
    pub buffer: Weak<cosmic_text::Buffer>,
    /// The position of the text.
    pub position: Point,
    /// The color of the text.
    pub color: Color,
    /// The clip bounds of the text.
    pub clip_bounds: Rectangle,
}

impl PartialEq for Raw {
    fn eq(&self, _other: &Self) -> bool {
        // TODO: There is no proper way to compare raw buffers
        // For now, no two instances of `Raw` text will be equal.
        // This should be fine, but could trigger unnecessary redraws
        // in the future.
        false
    }
}

/// Measures the dimensions of the given [`cosmic_text::Buffer`].
pub fn measure(buffer: &cosmic_text::Buffer) -> (Size, bool) {
    let (width, height, has_rtl) = buffer.layout_runs().fold(
        (0.0, 0.0, false),
        |(width, height, has_rtl), run| {
            (
                run.line_w.max(width),
                height + run.line_height,
                has_rtl || run.rtl,
            )
        },
    );

    (Size::new(width, height), has_rtl)
}

/// Aligns the given [`cosmic_text::Buffer`] with the given [`Alignment`]
/// and returns its minimum [`Size`].
pub fn align(
    buffer: &mut cosmic_text::Buffer,
    font_system: &mut cosmic_text::FontSystem,
    alignment: Alignment,
) -> Size {
    let (min_bounds, has_rtl) = measure(buffer);
    let mut needs_relayout = has_rtl;

    if let Some(align) = to_align(alignment) {
        let has_multiple_lines = buffer.lines.len() > 1
            || buffer.lines.first().is_some_and(|line| {
                line.layout_opt().is_some_and(|layout| layout.len() > 1)
            });

        if has_multiple_lines {
            for line in &mut buffer.lines {
                let _ = line.set_align(Some(align));
            }

            needs_relayout = true;
        } else if let Some(line) = buffer.lines.first_mut() {
            needs_relayout |= line.set_align(None);
        }
    }

    if needs_relayout {
        log::trace!("Relayouting paragraph...");

        buffer.set_size(Some(min_bounds.width), Some(min_bounds.height));
        buffer.shape_until_scroll(font_system, false);
    }

    min_bounds
}

/// A family whose name ends with this asks for its figures of one width (OpenType
/// `tnum`), for numbers in a column. [`Font`] is `Copy` and has no room for
/// features.
pub const TABULAR: &str = " +tnum";

/// The family a font names, and whether with [`TABULAR`] figures.
fn plain_family(family: font::Family) -> (font::Family, bool) {
    if let font::Family::Name(name) = family
        && let Some(name) = name.strip_suffix(TABULAR)
    {
        return (font::Family::Name(name), true);
    }
    (family, false)
}

/// Returns the attributes of the given [`Font`].
pub fn to_attributes(font: Font) -> cosmic_text::Attrs<'static> {
    let (family, tabular) = plain_family(font.family);
    let attrs = cosmic_text::Attrs::new()
        .family(to_family(family))
        .weight(to_weight(font.weight))
        .stretch(to_stretch(font.stretch))
        .style(to_style(font.style));
    if tabular {
        let mut features = cosmic_text::FontFeatures::new();
        let _ = features.enable(cosmic_text::FeatureTag::new(b"tnum"));
        attrs.font_features(features)
    } else {
        attrs
    }
}

/// Returns the attributes of the given [`Font`] with Apple SF Pro optical
/// tracking (em units) matched to macOS CoreText HIG specs. Never alters
/// monospace fonts so terminal/code grids stay strictly aligned.
pub fn to_attributes_for_size(font: Font, size_px: f32) -> cosmic_text::Attrs<'static> {
    let attrs = to_attributes(font);
    let is_sf_ui = match plain_family(font.family).0 {
        font::Family::SansSerif => true,
        font::Family::Name(n) => {
            n.eq_ignore_ascii_case("SF Pro Text")
                || n.eq_ignore_ascii_case("SF Pro Display")
                || n.eq_ignore_ascii_case("SF Pro")
        }
        _ => false,
    };
    if !is_sf_ui {
        return attrs;
    }
    let tracking_em = if size_px <= 11.5 {
        0.004
    } else if size_px <= 13.5 {
        -0.006
    } else if size_px <= 16.5 {
        -0.012
    } else if size_px < 20.0 {
        -0.016
    } else {
        -0.019
    };
    attrs.letter_spacing(tracking_em)
}

fn to_family(family: font::Family) -> cosmic_text::Family<'static> {
    match family {
        font::Family::Name(name) => cosmic_text::Family::Name(name),
        font::Family::SansSerif => cosmic_text::Family::SansSerif,
        font::Family::Serif => cosmic_text::Family::Serif,
        font::Family::Cursive => cosmic_text::Family::Cursive,
        font::Family::Fantasy => cosmic_text::Family::Fantasy,
        font::Family::Monospace => cosmic_text::Family::Monospace,
    }
}

fn to_weight(weight: font::Weight) -> cosmic_text::Weight {
    match weight {
        font::Weight::Thin => cosmic_text::Weight::THIN,
        font::Weight::ExtraLight => cosmic_text::Weight::EXTRA_LIGHT,
        font::Weight::Light => cosmic_text::Weight::LIGHT,
        font::Weight::Normal => cosmic_text::Weight::NORMAL,
        font::Weight::Medium => cosmic_text::Weight::MEDIUM,
        font::Weight::Semibold => cosmic_text::Weight::SEMIBOLD,
        font::Weight::Bold => cosmic_text::Weight::BOLD,
        font::Weight::ExtraBold => cosmic_text::Weight::EXTRA_BOLD,
        font::Weight::Black => cosmic_text::Weight::BLACK,
    }
}

fn to_stretch(stretch: font::Stretch) -> cosmic_text::Stretch {
    match stretch {
        font::Stretch::UltraCondensed => cosmic_text::Stretch::UltraCondensed,
        font::Stretch::ExtraCondensed => cosmic_text::Stretch::ExtraCondensed,
        font::Stretch::Condensed => cosmic_text::Stretch::Condensed,
        font::Stretch::SemiCondensed => cosmic_text::Stretch::SemiCondensed,
        font::Stretch::Normal => cosmic_text::Stretch::Normal,
        font::Stretch::SemiExpanded => cosmic_text::Stretch::SemiExpanded,
        font::Stretch::Expanded => cosmic_text::Stretch::Expanded,
        font::Stretch::ExtraExpanded => cosmic_text::Stretch::ExtraExpanded,
        font::Stretch::UltraExpanded => cosmic_text::Stretch::UltraExpanded,
    }
}

fn to_style(style: font::Style) -> cosmic_text::Style {
    match style {
        font::Style::Normal => cosmic_text::Style::Normal,
        font::Style::Italic => cosmic_text::Style::Italic,
        font::Style::Oblique => cosmic_text::Style::Oblique,
    }
}

fn to_align(alignment: Alignment) -> Option<cosmic_text::Align> {
    match alignment {
        Alignment::Default => None,
        Alignment::Left => Some(cosmic_text::Align::Left),
        Alignment::Center => Some(cosmic_text::Align::Center),
        Alignment::Right => Some(cosmic_text::Align::Right),
        Alignment::Justified => Some(cosmic_text::Align::Justified),
    }
}

/// Converts some [`Shaping`] strategy to a [`cosmic_text::Shaping`] strategy.
pub fn to_shaping(shaping: Shaping, text: &str) -> cosmic_text::Shaping {
    to_shaping_ascii(shaping, text.is_ascii())
}

#[inline]
/// Converts some [`Shaping`] strategy to a [`cosmic_text::Shaping`] strategy.
pub fn to_shaping_ascii(
    shaping: Shaping,
    is_ascii: bool,
) -> cosmic_text::Shaping {
    match shaping {
        Shaping::Auto => {
            if is_ascii {
                cosmic_text::Shaping::Basic
            } else {
                cosmic_text::Shaping::Advanced
            }
        }
        Shaping::Basic => cosmic_text::Shaping::Basic,
        Shaping::Advanced => cosmic_text::Shaping::Advanced,
    }
}

/// Converts some [`Wrapping`] strategy to a [`cosmic_text::Wrap`] strategy.
pub fn to_wrap(wrapping: Wrapping) -> cosmic_text::Wrap {
    match wrapping {
        Wrapping::None => cosmic_text::Wrap::None,
        Wrapping::Word => cosmic_text::Wrap::Word,
        Wrapping::Glyph => cosmic_text::Wrap::Glyph,
        Wrapping::WordOrGlyph => cosmic_text::Wrap::WordOrGlyph,
    }
}

/// Converts some [`Ellipsize`] strategy to a [`cosmic_text::Ellipsize`] strategy.
pub fn to_ellipsize(
    ellipsize: crate::core::text::Ellipsize,
) -> cosmic_text::Ellipsize {
    match ellipsize {
        crate::core::text::Ellipsize::None => cosmic_text::Ellipsize::None,
        crate::core::text::Ellipsize::Start(limit) => {
            cosmic_text::Ellipsize::Start(to_ellipsize_height_limit(limit))
        }
        crate::core::text::Ellipsize::Middle(limit) => {
            cosmic_text::Ellipsize::Middle(to_ellipsize_height_limit(limit))
        }
        crate::core::text::Ellipsize::End(limit) => {
            cosmic_text::Ellipsize::End(to_ellipsize_height_limit(limit))
        }
    }
}

pub fn to_ellipsize_height_limit(
    limit: crate::core::text::EllipsizeHeightLimit,
) -> cosmic_text::EllipsizeHeightLimit {
    match limit {
        crate::core::text::EllipsizeHeightLimit::Lines(lines) => {
            cosmic_text::EllipsizeHeightLimit::Lines(lines)
        }
        crate::core::text::EllipsizeHeightLimit::Height(height) => {
            cosmic_text::EllipsizeHeightLimit::Height(height)
        }
    }
}

/// Converts some [`Color`] to a [`cosmic_text::Color`].
pub fn to_color(color: Color) -> cosmic_text::Color {
    let [r, g, b, a] = color.into_rgba8();

    cosmic_text::Color::rgba(r, g, b, a)
}

/// A text renderer coupled to `iced_graphics`.
pub trait Renderer {
    /// Draws the given [`Raw`] text.
    fn fill_raw(&mut self, raw: Raw);
}
