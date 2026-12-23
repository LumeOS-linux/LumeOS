//! Text styles: macOS's (Human Interface Guidelines, macOS built-in text
//! styles), checked on Tahoe's own screens. Every lume text takes one of
//! these, never a size or a weight of its own (`tests/text_tokens.rs` lists
//! the ones that still do).
//!
//! Measured on macOS Tahoe (@2x screenshots against SF Pro 22.3 rendered):
//! toolbar titles 15 Semibold (Title 3 emphasized), group titles 13 Semibold
//! (Headline, which the HIG gives as Bold), rows, sidebars, menus and the menu
//! bar 13 Regular (Body), descriptions and icon labels 12 (Callout), column
//! headers, subtitles and dense table cells 11 (Subheadline), a sidebar's
//! section title 11 Semibold, Settings' page header 22 Bold in SF Pro Display
//! (Title 1 emphasized).
//!
//! Sizes are real pixels: SF Pro Text below 20, SF Pro Display from 20 up,
//! as macOS switches. libcosmic's own presets (`widget::text::body`,
//! `caption`, `heading`, `title1..4`) are not used: their 14/12/20 px times
//! the 13/14 text scale gave 11.14 and 18.57.
//!
//! LumeOS's own styles sit between macOS's, at the half pixels its chrome
//! was drawn at (the Viewer's toolbar, inspector, menu and toast): their
//! leading is libcosmic's 1.4 em in whole pixels, so a text moved onto them
//! keeps its size, its weight and, within half a pixel, its line.

use std::borrow::Cow;
use std::sync::atomic::{AtomicU32, Ordering};

use cosmic::iced::font::{Family, Weight};
use cosmic::iced::core::text::LineHeight;
use cosmic::iced::{Font, Pixels};
use cosmic::widget;
use lume_tokens::values::text as values;
use lume_tokens::{Set, TextStyle, Weight as Heft};

/// The interface's monospace (paths, keys, hashes, values typed by hand).
/// The terminal keeps the font its user picks.
pub const MONO_FAMILY: &str = values::MONO_FAMILY;
const TEXT_FAMILY: &str = values::TEXT_FAMILY;
const DISPLAY_FAMILY: &str = values::DISPLAY_FAMILY;

/// Canonical LumeOS typography tokens shared across every desktop app
/// (Settings, Files, Launcher, Bar, Monitor, Viewer, Edit, Player, Calc, Term).
/// Always scale sizes through [`px`] so the user's `ui_font_size` preference
/// scales every surface proportionally.
pub const SIZE_PAGE_TITLE: f32 = values::SIZE_PAGE_TITLE;
pub const SIZE_ROW: f32 = values::SIZE_ROW;
pub const SIZE_CTL: f32 = values::SIZE_CTL;
pub const SIZE_SUB: f32 = values::SIZE_SUB;
pub const SIZE_COMPACT: f32 = values::SIZE_COMPACT;
pub const SIZE_GROUP: f32 = values::SIZE_GROUP;

/// Canonical font weights shared across every desktop app.
/// - `WEIGHT_TITLE`: page headers, active tabs, section headers, filled accent actions.
/// - `WEIGHT_ROW`: row titles, sidebar items, launcher titles & search, menus, neutral controls.
/// - `WEIGHT_BODY`: subtitles, helper descriptions, secondary metadata.
pub const WEIGHT_TITLE: Weight = weight(values::WEIGHT_TITLE);
pub const WEIGHT_ROW: Weight = weight(values::WEIGHT_ROW);
pub const WEIGHT_BODY: Weight = weight(values::WEIGHT_BODY);

/// A token's weight, as iced has it.
const fn weight(w: Heft) -> Weight {
    match w {
        Heft::Regular => Weight::Normal,
        Heft::Medium => Weight::Medium,
        Heft::Semibold => Weight::Semibold,
        Heft::Bold => Weight::Bold,
    }
}

/// A macOS text style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Style {
    /// 26/32, Regular; emphasized Bold. Display.
    LargeTitle,
    /// 22/26, Regular; emphasized Bold. Display.
    Title1,
    /// 17/22, Regular; emphasized Bold.
    Title2,
    /// 15/20, Regular; emphasized Semibold (a window's title).
    Title3,
    /// 13/16, Semibold; emphasized Bold (a window's title over a subtitle).
    Headline,
    /// 13/16, Regular; emphasized Semibold.
    Body,
    /// 12/15, Regular; emphasized Semibold.
    Callout,
    /// 11/14, Regular; emphasized Semibold (a sidebar's section title).
    Subheadline,
    /// 10/13, Regular; emphasized Semibold.
    Footnote,
    /// 10/13, Regular; emphasized Medium.
    Caption,
    /// LumeOS: 14.5/20, Regular; emphasized Semibold (an inspector's title,
    /// an empty state's title).
    PaneTitle,
    /// LumeOS: 13.5/19, Regular; emphasized Semibold (a window's title in a
    /// compact toolbar).
    ToolbarTitle,
    /// LumeOS: 13/18, Medium; emphasized Semibold (a menu's row, a toast).
    Row,
    /// LumeOS: 12.5/18, Regular; emphasized Semibold (a value, a button's
    /// label, a hint).
    Control,
    /// LumeOS: 12/17, Medium; emphasized Semibold (a readout in a capsule,
    /// as the zoom's percent).
    Readout,
    /// LumeOS: 11.5/16, Regular; emphasized Medium (a shortcut, a counter
    /// badge).
    Compact,
    /// LumeOS: 10.5/15, Regular; emphasized Semibold (a group's uppercase
    /// title).
    GroupTitle,
    /// Calculator: 28/34, Regular (a digit's key).
    KeyDigit,
    /// Calculator: 23/28, Medium (AC, %, ⌫).
    KeyTool,
    /// Calculator: 33/40, Medium (an operator's sign).
    KeySign,
    /// Calculator: 20/24, Regular (a function's name).
    KeyName,
    /// 92/94, Semibold: the time over the wallpaper.
    Clock,
    /// 23/28, Medium: the date under it.
    ClockDate,
}

impl Style {
    pub const ALL: [Style; 10] = [
        Style::LargeTitle,
        Style::Title1,
        Style::Title2,
        Style::Title3,
        Style::Headline,
        Style::Body,
        Style::Callout,
        Style::Subheadline,
        Style::Footnote,
        Style::Caption,
    ];

    /// LumeOS's own, between macOS's.
    pub const LUME: [Style; 7] = [
        Style::PaneTitle,
        Style::ToolbarTitle,
        Style::Row,
        Style::Control,
        Style::Readout,
        Style::Compact,
        Style::GroupTitle,
    ];

    /// A calculator's keys, at the sizes macOS draws its Calculator's.
    pub const KEYS: [Style; 4] = [Style::KeyDigit, Style::KeyTool, Style::KeySign, Style::KeyName];

    /// Its line of `[text.style]` (`tokens.toml`).
    pub fn token(self, set: &Set) -> TextStyle {
        let style = &set.text.style;
        match self {
            Style::LargeTitle => style.large_title,
            Style::Title1 => style.title1,
            Style::Title2 => style.title2,
            Style::Title3 => style.title3,
            Style::Headline => style.headline,
            Style::Body => style.body,
            Style::Callout => style.callout,
            Style::Subheadline => style.subheadline,
            Style::Footnote => style.footnote,
            Style::Caption => style.caption,
            Style::PaneTitle => style.pane_title,
            Style::ToolbarTitle => style.toolbar_title,
            Style::Row => style.row,
            Style::Control => style.control,
            Style::Readout => style.readout,
            Style::Compact => style.compact,
            Style::GroupTitle => style.group_title,
            Style::KeyDigit => style.key_digit,
            Style::KeyTool => style.key_tool,
            Style::KeySign => style.key_sign,
            Style::KeyName => style.key_name,
            Style::Clock => style.clock,
            Style::ClockDate => style.clock_date,
        }
    }

    /// (size, line height, weight, emphasized weight) at scale 1.
    fn spec(self) -> (f32, f32, Weight, Weight) {
        let t = self.token(crate::tokens::now());
        (t.size, t.line, weight(t.weight), weight(t.emphasized))
    }

    /// The size, px.
    pub fn size(self) -> f32 {
        self.spec().0 * scale()
    }

    /// The line height, px (the HIG's leading).
    pub fn line_height(self) -> f32 {
        (self.spec().1 * scale()).round()
    }

    pub fn weight(self) -> Weight {
        self.spec().2
    }

    pub fn emphasized_weight(self) -> Weight {
        self.spec().3
    }

    /// SF Pro Display: macOS's switch, at 20 px.
    pub fn display(self) -> bool {
        self.spec().0 >= 20.0
    }

    pub fn font(self) -> Font {
        face(self.display(), self.weight())
    }

    pub fn font_emphasized(self) -> Font {
        face(self.display(), self.emphasized_weight())
    }

    /// The interface's monospace, Regular (at this style's size, through [`mono`]).
    pub fn font_mono(self) -> Font {
        Font { family: Family::Name(MONO_FAMILY), weight: Weight::Normal, ..Font::DEFAULT }
    }
}

/// The theme's family, or SF Pro Display in its place from 20 px up when the
/// theme's is SF Pro Text.
fn face(display: bool, weight: Weight) -> Font {
    let base = cosmic::font::default();
    let family = match base.family {
        Family::Name(TEXT_FAMILY) if display => Family::Name(DISPLAY_FAMILY),
        f => f,
    };
    Font { family, weight, ..base }
}

/// `font` with figures of one width (OpenType `tnum`), for numbers that stand
/// in a column or change in place.
pub fn tabular(font: Font) -> Font {
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    static NAMES: Mutex<BTreeMap<&'static str, &'static str>> = Mutex::new(BTreeMap::new());
    let Family::Name(name) = font.family else { return font };
    let suffix = cosmic::iced::advanced::graphics::text::TABULAR;
    if name.ends_with(suffix) {
        return font;
    }
    // A family is one of a few, for the life of the process.
    let mut names = NAMES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let name = names.entry(name).or_insert_with(|| format!("{name}{suffix}").leak());
    Font { family: Family::Name(name), ..font }
}

/// The thin face of large figures (the Calculator's display): SF Pro Display Light.
pub fn figures() -> Font {
    face(true, Weight::Light)
}

/// The width of `s` on one line in `font` at `size` px.
pub fn width(s: &str, font: Font, size: f32) -> f32 {
    use cosmic::iced::advanced::text::{self, Paragraph as _};
    use cosmic::iced::{Size, alignment};
    cosmic::iced::advanced::graphics::text::Paragraph::with_text(text::Text {
        content: s,
        bounds: Size::INFINITE,
        size: Pixels(size),
        line_height: LineHeight::default(),
        font,
        align_x: text::Alignment::Default,
        align_y: alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::None,
        ellipsize: text::Ellipsize::None,
    })
    .min_width()
}

/// The user's text size over macOS's: the GNOME interface font in px (the
/// one libcosmic's text scale reads) over Body's 13. 1 at "SF Pro Text 9.75".
static SCALE: AtomicU32 = AtomicU32::new(0);

pub fn scale() -> f32 {
    match SCALE.load(Ordering::Relaxed) {
        0 => 1.0,
        bits => f32::from_bits(bits),
    }
}

/// Update the global text scale (at startup from `lume_ui::settings` or live
/// at runtime when the user changes `Text size` in Settings). Stored in an
/// `AtomicU32` so the next frame picks up the new scale immediately.
pub fn set_scale(scale: f32) {
    if scale.is_finite() && (0.5..=3.0).contains(&scale) {
        SCALE.store(scale.to_bits(), Ordering::Relaxed);
    }
}

/// Scale a logical font size (authored at macOS's 13 px body baseline) by the
/// live global UI text scale (`scale()`).
pub fn px(base: f32) -> f32 {
    base * scale()
}

/// A text widget in `style`.
pub type Text<'a> = widget::Text<'a, cosmic::Theme, cosmic::Renderer>;

fn build<'a>(s: impl Into<Cow<'a, str>> + 'a, style: Style, font: Font) -> Text<'a> {
    widget::text(s)
        .size(Pixels(style.size()))
        .line_height(LineHeight::Absolute(Pixels(style.line_height())))
        .font(font)
}

/// `s` in `style`, at its regular weight.
pub fn text<'a>(s: impl Into<Cow<'a, str>> + 'a, style: Style) -> Text<'a> {
    build(s, style, style.font())
}

/// `s` in `style`, at its emphasized weight.
pub fn emphasized<'a>(s: impl Into<Cow<'a, str>> + 'a, style: Style) -> Text<'a> {
    build(s, style, style.font_emphasized())
}

/// `s` in `style`, emphasized or not.
pub fn styled<'a>(s: impl Into<Cow<'a, str>> + 'a, style: Style, emphasized: bool) -> Text<'a> {
    let font = if emphasized { style.font_emphasized() } else { style.font() };
    build(s, style, font)
}

/// `s` in `style` made `share` of its size, the line with it: for what
/// shrinks with its window, a calculator's key.
pub fn scaled<'a>(s: impl Into<Cow<'a, str>> + 'a, style: Style, share: f32) -> Text<'a> {
    let line = LineHeight::Absolute(Pixels((style.line_height() * share).round()));
    text(s, style).size(Pixels(style.size() * share)).line_height(line)
}

/// `s` in the interface's monospace, at `style`'s size.
pub fn mono<'a>(s: impl Into<Cow<'a, str>> + 'a, style: Style) -> Text<'a> {
    build(s, style, style.font_mono())
}

/// The theme's monospace, the one chosen in the settings, for what is read
/// or typed digit by digit. [`mono`] is not it: that one is the interface's
/// own, the same whatever is chosen.
pub fn code_font(weight: Weight) -> Font {
    Font { weight, ..cosmic::font::mono() }
}

/// A code or a password in [`code_font`], in `style`, emphasized or not.
pub fn code<'a>(s: impl Into<Cow<'a, str>> + 'a, style: Style, emphasized: bool) -> Text<'a> {
    build(s, style, code_font(if emphasized { style.emphasized_weight() } else { style.weight() }))
}

macro_rules! styles {
    ($($name:ident => $style:ident),* $(,)?) => {$(
        #[doc = concat!("`s` in [`Style::", stringify!($style), "`].")]
        pub fn $name<'a>(s: impl Into<Cow<'a, str>> + 'a) -> Text<'a> {
            text(s, Style::$style)
        }
    )*};
}

styles! {
    large_title => LargeTitle,
    title1 => Title1,
    title2 => Title2,
    title3 => Title3,
    headline => Headline,
    body => Body,
    callout => Callout,
    subheadline => Subheadline,
    footnote => Footnote,
    caption => Caption,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_styles_are_macos_s() {
        let got: Vec<(f32, f32, u16)> = Style::ALL
            .iter()
            .map(|s| (s.spec().0, s.spec().1, weight_num(s.weight())))
            .collect();
        assert_eq!(
            got,
            [
                (26.0, 32.0, 400),
                (22.0, 26.0, 400),
                (17.0, 22.0, 400),
                (15.0, 20.0, 400),
                (13.0, 16.0, 600),
                (13.0, 16.0, 400),
                (12.0, 15.0, 400),
                (11.0, 14.0, 400),
                (10.0, 13.0, 400),
                (10.0, 13.0, 400),
            ]
        );
        // Tahoe, measured: toolbar title, page header, sidebar section.
        assert_eq!(weight_num(Style::Title3.emphasized_weight()), 600);
        assert_eq!(weight_num(Style::Title1.emphasized_weight()), 700);
        assert_eq!(weight_num(Style::Subheadline.emphasized_weight()), 600);
    }

    #[test]
    fn lume_s_styles_keep_libcosmic_s_line() {
        // What the Viewer drew by hand: size, weight and libcosmic's 1.4 em.
        let got: Vec<(f32, u16, u16)> = Style::LUME
            .iter()
            .map(|s| (s.spec().0, weight_num(s.weight()), weight_num(s.emphasized_weight())))
            .collect();
        assert_eq!(
            got,
            [
                (14.5, 400, 600),
                (13.5, 400, 600),
                (13.0, 500, 600),
                (12.5, 400, 600),
                (12.0, 500, 600),
                (11.5, 400, 500),
                (10.5, 400, 600),
            ]
        );
        for s in Style::LUME {
            assert!(!s.display(), "{s:?}");
            assert_eq!(s.line_height().fract(), 0.0, "{s:?}");
            assert!((s.line_height() - s.size() * 1.4).abs() <= 0.5, "{s:?}");
            assert!(!Style::ALL.contains(&s), "{s:?}");
        }
    }

    #[test]
    fn display_from_twenty_px() {
        let display: Vec<Style> = Style::ALL.into_iter().filter(|s| s.display()).collect();
        assert_eq!(display, [Style::LargeTitle, Style::Title1]);
        assert!(Style::KEYS.iter().all(|s| s.display()));
    }

    #[test]
    fn whole_pixels_at_scale_one() {
        for s in Style::ALL.into_iter().chain(Style::KEYS) {
            assert_eq!(s.size().fract(), 0.0, "{s:?}");
            // SF Pro's ascent + descent is 1.19 em: Title 1's 26 on 22 is the tightest.
            assert!(s.line_height() >= s.size() * 1.18, "{s:?}");
        }
    }

    fn weight_num(w: Weight) -> u16 {
        match w {
            Weight::Thin => 100,
            Weight::ExtraLight => 200,
            Weight::Light => 300,
            Weight::Normal => 400,
            Weight::Medium => 500,
            Weight::Semibold => 600,
            Weight::Bold => 700,
            Weight::ExtraBold => 800,
            Weight::Black => 900,
        }
    }
}
