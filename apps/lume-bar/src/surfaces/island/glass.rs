// SPDX-License-Identifier: GPL-3.0-or-later
//! The island's Liquid Glass (F73): its pill in the bar and the open island
//! are lenses of lume-comp's, whose edge bends what is behind and catches the
//! light. (The banners stay opaque for now: F73b.) The bar draws over each lens a card of the island's
//! opacity (Settings > Appearance > Island transparency) in the gray of its
//! tone, light (dark text on it) or dark (white text), which lume-comp chooses
//! by what is behind: the glass that needs the least veil for what is written
//! on it to read, and tells by the lens's namespace (`<namespace>/lens`).
//!
//! Only where lume-comp can make a part of a surface a lens
//! ([`lens::is_supported`]) and blur is on; elsewhere the island stays the
//! opaque one it was.

use std::time::{Duration, Instant};

use cosmic::iced::runtime::platform_specific::wayland::lens::{self, Lens};
use cosmic::iced::{Color, Rectangle};
use lume_shell_core::island_glass::IslandGlassConfig;

/// The tone of the lens of the pill in the bar.
pub(crate) const BAR_LENS: &str = "lume_bar/lens";
/// The tone of the lens of the open island.
pub(crate) const ISLAND_LENS: &str = "lume_island/lens";

/// The island in glass now: how opaque its card is, and how much of the dark
/// glass it is (0 light, 1 dark; in between while it turns).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct IslandGlass {
    pub opacity: f32,
    pub tone: f32,
}

/// Whether the island has a lens of lume-comp's under it, as Settings has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lensing {
    /// No glass: blur is off.
    None,
    /// Its card opaque (island transparency 0 %): no lens, the theme's tone.
    Opaque,
    /// A lens, whose tone lume-comp measures.
    Lens,
}

impl Lensing {
    pub(crate) fn of(config: Option<IslandGlassConfig>) -> Self {
        match config {
            None => Lensing::None,
            // Read clamped to 1 at most (`IslandGlassConfig::from_json`); not a
            // number, the default.
            Some(c) if !(c.transparency < 1.0) => Lensing::Opaque,
            Some(_) => Lensing::Lens,
        }
    }
}

/// Settings went from `before` to `after`: when the island's lens comes or
/// goes, the tone lume-comp last told for it (in `namespaces`) is forgotten,
/// as it no longer says what is behind: opaque, the island takes the
/// theme's; back on a lens, the theme's until lume-comp tells it again.
/// `true` when there is a lens again, to be asked for its tone at once
/// (an older lume-comp kept measuring under the opaque card and does not
/// tell a tone that did not change).
pub(crate) fn lensing_changed(
    before: Option<IslandGlassConfig>,
    after: Option<IslandGlassConfig>,
    namespaces: &[&str],
) -> bool {
    let (was, is) = (Lensing::of(before), Lensing::of(after));
    if was == is {
        return false;
    }
    for namespace in namespaces {
        lume_ui::tone::forget(namespace);
    }
    is == Lensing::Lens
}

/// Back on a lens, lume-comp is asked for its tones (`Message::LensTones`)
/// over a connection of its own, beside the one its tones come by as they
/// change: an answer can come after a newer tone, or after the theme turned,
/// the lens went and came again, or lume-comp went or came back (R-25A B2).
/// Each question has a number, and only the answer to the last one is taken.
#[derive(Debug, Default)]
pub(crate) struct LensAsk {
    asked: u64,
    waiting: bool,
}

impl LensAsk {
    /// A new question, to be sent with the number it returns: the answer to an
    /// older one is no longer taken.
    pub(crate) fn ask(&mut self) -> u64 {
        self.asked = self.asked.wrapping_add(1);
        self.waiting = true;
        self.asked
    }

    /// The island is off a lens: an answer on its way is not waited for.
    pub(crate) fn cancel(&mut self) {
        self.waiting = false;
    }

    /// The theme turned, or lume-comp went or came back, while a question was
    /// on its way: its answer may tell what was before; asked again.
    pub(crate) fn again(&mut self) -> Option<u64> {
        self.waiting.then(|| self.ask())
    }

    /// The answer to question `asked`, with `config` and the island as they are
    /// now; `lenses` are the namespaces of the pill's lens and of the open
    /// island's. Taken only when it answers the last question, the island is
    /// still on a lens, and only for a lens lume-comp has told nothing of
    /// since it was forgotten: what it told since is newer. The open island's
    /// only while it is open (closing forgets it). `true` when a tone was set.
    pub(crate) fn answer(
        &mut self,
        asked: u64,
        tones: &[lume_shell_core::monitors::lume_wm::PopupTone],
        config: Option<IslandGlassConfig>,
        island_open: bool,
        (bar, island): (&str, &str),
    ) -> bool {
        if !self.waiting || asked != self.asked {
            return false;
        }
        self.waiting = false;
        if Lensing::of(config) != Lensing::Lens {
            return false;
        }
        let mut set = false;
        for tone in tones {
            let ours = tone.namespace == bar || (island_open && tone.namespace == island);
            if ours && lume_ui::tone::of(&tone.namespace).is_none() {
                lume_ui::tone::set(&tone.namespace, tone.dark, std::time::Duration::ZERO);
                set = true;
            }
        }
        set
    }
}

/// The gray of the glass's card on one side: the material's, which lume-comp
/// tints what is behind for (`lume::glass::Tint`).
fn gray(dark: bool) -> f32 {
    lume_ui::tokens::now().popup_glass.gray.get(dark) / 255.0
}

/// The colours of the shell's palette on one side.
fn side(dark: bool) -> crate::Look {
    crate::Look::of(lume_ui::tokens::now(), dark, Color::default(), 1.0, true)
}

/// The dormant handle, which has no lens: opaque, and what it says woken.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Handle {
    pub fill: Color,
    pub edge: Color,
    pub ink: Color,
}

impl Handle {
    /// Black in either theme.
    pub(crate) const TODAY: Handle = Handle {
        fill: Color { r: 0.020, g: 0.024, b: 0.035, a: 1.0 },
        edge: Color { r: 0.22, g: 0.24, b: 0.29, a: 1.0 },
        ink: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.94 },
    };

    /// In the set `nevoa` it is of the pill's own material, made opaque:
    /// `glass`'s, or without one the `dark` side's card.
    pub(crate) fn of(glass: Option<IslandGlass>, dark: bool) -> Handle {
        if !crate::surfaces::kit::nevoa() {
            return Self::TODAY;
        }
        let p = side(glass.map_or(dark, |g| g.dark()));
        let fill = Color { a: 1.0, ..glass.map_or(p.sheet.solid, |g| g.card(0.0)) };
        Handle { fill, edge: lume_ui::palette::atop(p.sheet.line, fill), ink: glass.map_or(p.fg, |g| g.fg()) }
    }
}

/// The two ends of what can be behind the island: what reads over both reads
/// over anything.
pub(crate) const ENDS: [Color; 2] = [Color::BLACK, Color::WHITE];

/// What the inks beside the main one are held to: a little over
/// [`lume_ui::palette::READS`], so that what is drawn in 8 bits is not under it.
const READS: f64 = 4.6;

/// From this opacity on, the secondary ink reads on a sheet over anything.
const SECONDARY_READS: f32 = 0.86;

impl IslandGlass {
    /// The island's glass where it has one: `config` as Settings has it
    /// (`None` without blur), its lens told its tone by `namespace`, the
    /// theme's tone until then. Opaque (island transparency 0 %), it has no
    /// lens (lume-comp draws none under it) and its tone is the theme's.
    pub(crate) fn now(config: Option<IslandGlassConfig>, namespace: &str, theme_dark: bool) -> Option<Self> {
        let config = config.filter(|_| lens::is_supported())?;
        Some(Self { opacity: config.transparency, tone: Self::tone_of(config, namespace, theme_dark) })
    }

    /// The tone of the island with `config`: the theme's when opaque, else the
    /// one lume-comp told for its lens by `namespace`, the theme's until then.
    pub(crate) fn tone_of(config: IslandGlassConfig, namespace: &str, theme_dark: bool) -> f32 {
        let theme = if theme_dark { 1.0 } else { 0.0 };
        let tone = if Lensing::of(Some(config)) == Lensing::Opaque {
            theme
        } else {
            lume_ui::tone::of(namespace).unwrap_or(theme)
        };
        tone.clamp(0.0, 1.0)
    }

    /// The open island's sheet, in the set `nevoa`: as clear as the pill, as
    /// lume-comp can be told of one opacity only.
    pub(crate) fn open_sheet(self) -> Self {
        self
    }

    /// The secondary ink on [`Self::open_sheet`], and the faint one: as far on
    /// the way to the main one as they take to read on the sheet and on a card
    /// on it, with black behind and with white.
    pub(crate) fn open_muted(&self) -> (Color, Color) {
        use lume_ui::palette::{atop, toward};
        let on = |dark: bool, pick: fn(&crate::Look) -> Color| {
            let (p, sheet) = (side(dark), Self { tone: f32::from(u8::from(dark)), ..*self }.card(0.0));
            let under = ENDS.map(|behind| atop(sheet, behind));
            toward(pick(&p), p.fg, &[under[0], under[1], atop(p.sheet.card, under[0]), atop(p.sheet.card, under[1])], READS)
        };
        let ink = |pick: fn(&crate::Look) -> Color| match self.tone {
            t if t <= 0.0 => on(false, pick),
            t if t >= 1.0 => on(true, pick),
            t => mix(on(false, pick), on(true, pick), t),
        };
        (ink(|p| p.fg_subtle), ink(|p| if p.dark { p.control.ink_3 } else { p.fg_subtle }))
    }

    pub(crate) fn secondary_reads(&self) -> bool {
        self.opacity >= SECONDARY_READS
    }

    pub(crate) fn dark(&self) -> bool {
        self.tone >= 0.5
    }

    /// From the light glass's `light` to the dark one's `dark`, as the tone.
    pub(crate) fn mix(&self, light: Color, dark: Color) -> Color {
        mix(light, dark, self.tone)
    }

    /// A colour of the shell's palette, in its tone.
    fn of(&self, pick: impl Fn(&crate::Look) -> Color) -> Color {
        match self.tone {
            t if t <= 0.0 => pick(&side(false)),
            t if t >= 1.0 => pick(&side(true)),
            t => mix(pick(&side(false)), pick(&side(true)), t),
        }
    }

    /// The card over the lens, `extra` more opaque (a hover).
    pub(crate) fn card(&self, extra: f32) -> Color {
        let (light, dark) = (gray(false), gray(true));
        let gray = light + (dark - light) * self.tone;
        Color::from_rgba(gray, gray, gray, (self.opacity + extra).clamp(0.0, 1.0))
    }

    /// The light rim inside its edge, as in the preview: a physical pixel of
    /// white, stronger on the light glass.
    ///
    /// In the set `nevoa`, the neutral line of every sheet, over the card: by
    /// itself it would show black or coloured on the glass.
    pub(crate) fn rim(&self) -> Color {
        if crate::surfaces::kit::nevoa() {
            return lume_ui::palette::atop(self.line(), self.card(0.0));
        }
        Color::from_rgba(1.0, 1.0, 1.0, 0.34 + (0.22 - 0.34) * self.tone)
    }

    /// The new look's line by itself, for a frame that lays it on its panel.
    pub(crate) fn line(&self) -> Color {
        self.of(|p| p.sheet.line)
    }

    /// What is written on it: the main text, the secondary (74 % on the light
    /// glass, 70 % on the dark, measured at 4.8:1 at least in the preview) and
    /// the faint. In the new look the secondary goes as far on the way to the
    /// main as it takes to read whatever is behind, this clear.
    pub(crate) fn fg(&self) -> Color {
        if crate::surfaces::kit::nevoa() {
            return self.of(|p| p.fg);
        }
        self.mix(Color::from_rgb8(0x12, 0x15, 0x1C), Color::WHITE)
    }

    pub(crate) fn fg_muted(&self) -> Color {
        if crate::surfaces::kit::nevoa() {
            return self.on_any_ground(|p| p.fg_subtle, READS);
        }
        self.mix(Color::from_rgba(0.071, 0.082, 0.110, 0.74), Color::from_rgba(1.0, 1.0, 1.0, 0.70))
    }

    /// The accent written with on it (a label, an icon, the equalizer): the
    /// popups' rule for their glass (`lume_ui::palette::accent_text`), on its
    /// tone; at rest only that side is worked out.
    ///
    /// In the new look, which keeps the theme's tone over anything, it goes as
    /// far on the way to the main ink as a mark takes to be seen on this glass,
    /// however clear, and on a card on it. While the tone turns, half way, not
    /// even the main ink reads.
    pub(crate) fn accent_text(&self, accent: Color) -> Color {
        use lume_ui::palette::{SEEN, accent_text, atop, toward};
        let on = |dark: bool| {
            let ink = accent_text(accent, dark);
            if !crate::surfaces::kit::nevoa() {
                return ink;
            }
            let (p, sheet) = (side(dark), Self { tone: f32::from(u8::from(dark)), ..*self }.card(0.0));
            let under = ENDS.map(|behind| atop(sheet, behind));
            toward(ink, p.fg, &[under[0], under[1], atop(p.sheet.card, under[0]), atop(p.sheet.card, under[1])], SEEN)
        };
        match self.tone {
            t if t <= 0.0 => on(false),
            t if t >= 1.0 => on(true),
            t => mix(on(false), on(true), t),
        }
    }

    /// Good news written on it (the Buds' charge), in the new look: the set's
    /// green, as far on the way to the main ink as it takes to read whatever
    /// is behind. The glass keeps the theme's tone over anything, so its own
    /// green meets the other end too.
    pub(crate) fn success(&self) -> Color {
        self.on_any_ground(|p| p.success, lume_ui::palette::READS)
    }

    /// The ink `pick` of its tone's palette, as it reads (`least`) on this card
    /// with black behind it and with white; the main one where not even it does.
    fn on_any_ground(&self, pick: impl Fn(&crate::Look) -> Color, least: f64) -> Color {
        let on = |dark: bool| {
            let (p, card) = (side(dark), Self { tone: f32::from(u8::from(dark)), ..*self }.card(0.0));
            lume_ui::palette::on_any_ground(pick(&p), p.fg, card, least)
        };
        match self.tone {
            t if t <= 0.0 => on(false),
            t if t >= 1.0 => on(true),
            t => mix(on(false), on(true), t),
        }
    }

    pub(crate) fn fg_faint(&self) -> Color {
        if crate::surfaces::kit::nevoa() {
            return self.on_any_ground(|p| if p.dark { p.control.ink_3 } else { p.fg_subtle }, READS);
        }
        self.mix(Color::from_rgba(0.071, 0.082, 0.110, 0.50), Color::from_rgba(1.0, 1.0, 1.0, 0.48))
    }
}

pub(crate) fn mix(a: Color, b: Color, k: f32) -> Color {
    let of = |a: f32, b: f32| a + (b - a) * k;
    Color::from_rgba(of(a.r, b.r), of(a.g, b.g), of(a.b, b.b), of(a.a, b.a))
}

/// Says the lens of the window being drawn: `shape` with corners of `radius`,
/// captured behind `area`, which should stay as it is while the shape moves
/// (another area is captured anew). A notch hangs from the screen's edge,
/// where `area` starts: its top corners are left above it, where nothing is
/// drawn.
pub(crate) fn set_lens(area: Rectangle, shape: Rectangle, radius: f32, notch: bool) {
    let rect = if notch {
        Rectangle { y: shape.y - radius, height: shape.height + radius, ..shape }
    } else {
        shape
    };
    lens::set(Lens { area, rect, radius });
}

/// Draws the light of the island's edge on its card at `bounds` with
/// corners of `radius`, where it is on this frame, at `tone` (0 light, 1
/// dark): the bar's popups' and its orbs' (`Edge::Soft`), inside its rim of
/// one physical pixel, so that the island and its orbs have the same edge.
/// lume-comp's lens under it bends without a light of its own (F73): lit
/// there, under a card that hides it but where it is smoothed, it was twice
/// as bright. A notch's top corners are above the screen, where nothing is
/// drawn, as [`set_lens`] has them: their light is not even made.
///
/// `grown` is how far it is out of the dormant handle, which has none: the
/// light comes and goes with it (`Shape::p`). `moving`, its corners are on
/// whole physical pixels: a frame of its way rasterizes the light of no
/// corner another frame, or another opening, already did, and the popups'
/// stay kept.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_edge<R>(
    renderer: &mut R,
    bounds: Rectangle,
    radius: f32,
    notch: bool,
    tone: f32,
    scale: f32,
    moving: bool,
    grown: f32,
) where
    R: cosmic::iced::core::renderer::Renderer
        + cosmic::iced::core::image::Renderer<Handle = cosmic::iced::core::image::Handle>,
{
    // The set `nevoa` has no light on any edge.
    if !(grown > 0.0) || crate::surfaces::kit::nevoa() {
        return;
    }
    let radius = if moving { on_grid(radius, scale) } else { radius };
    let (lit, radius) = edge_of(bounds, radius, notch, scale);
    let light = lume_ui::relief::Lens::raised(tone).with_edge(lume_ui::relief::Edge::Soft);
    renderer.with_layer(bounds, |renderer| {
        renderer.with_opacity(grown.min(1.0), |renderer| {
            lume_ui::relief::draw_lens_within(renderer, lit, radius, light, scale, bounds);
        });
    });
}

/// `v` on the physical pixel grid at `scale`.
fn on_grid(v: f32, scale: f32) -> f32 {
    let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    (v * s).round() / s
}

/// Where [`draw_edge`] draws the light of the card at `bounds` with corners
/// of `radius`: on the pixel grid, as the card at rest and the orbs'
/// (`lume_ui::frame::FrameGeometry`), inside its rim of one physical pixel,
/// and for a notch from above the screen.
fn edge_of(bounds: Rectangle, radius: f32, notch: bool, scale: f32) -> (Rectangle, f32) {
    let (x0, y0) = (on_grid(bounds.x, scale), on_grid(bounds.y, scale));
    let (x1, y1) = (on_grid(bounds.x + bounds.width, scale), on_grid(bounds.y + bounds.height, scale));
    let px = lume_ui::frame::physical_px(scale).min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
    let inner = Rectangle { x: x0 + px, y: y0 + px, width: (x1 - x0 - 2.0 * px).max(0.0), height: (y1 - y0 - 2.0 * px).max(0.0) };
    let radius = (radius - px).max(0.0);
    let lit = if notch { Rectangle { y: inner.y - radius - px, height: inner.height + radius + px, ..inner } } else { inner };
    (lit, radius)
}

/// How wide the band the pill's lens is captured in is, at least: wider than
/// the pill grows (its title is cut at 17 characters, its artist at 12).
const PILL_BAND_W: f32 = 480.0;
/// And how tall: the pill (34 at most, swelling) and its spring's stretch.
const PILL_BAND_H: f32 = 48.0;

/// Where the pill's lens is captured, the pill laid out at `at`: a band of
/// the bar around it that stays as it is while the pill grows, swells and
/// says another thing, so that nothing is captured again for it. Hanging
/// from the screen's edge (`notch`), it starts there.
pub(crate) fn pill_area(at: Rectangle, notch: bool) -> Rectangle {
    let width = PILL_BAND_W.max(at.width + 32.0);
    let y = if notch { at.y } else { at.center_y() - PILL_BAND_H / 2.0 };
    Rectangle { x: at.center_x() - width / 2.0, y, width, height: PILL_BAND_H }
}

/// Where the open island's lens is captured: its window, which stays as
/// large while it is open; hanging from the screen's edge (`notch`), from
/// `top`, the capsule's top at rest, on.
pub(crate) fn island_area(window: Rectangle, top: f32, notch: bool) -> Rectangle {
    if notch {
        let bottom = window.y + window.height;
        Rectangle { y: top, height: (bottom - top).max(0.0), ..window }
    } else {
        window
    }
}

/// The island and the bar are two windows, and nothing makes a frame of one be
/// seen with a frame of the other: whichever hands the pill over at once, there
/// is a frame of both (two cards, twice as opaque) or of neither. Two lenses, one
/// over the other, are darker as well (three shades of 255 over a vivid
/// wallpaper, on glass as clear as the owner's): so the bar's, still bare, takes
/// the place of the island's in one go (`lens::trade`), and this long after, with
/// that surely on screen, the one card fades into the other.
const HOLD: Duration = Duration::from_millis(40);
/// How long the fade takes: a frame late, either window is off by a step of it,
/// which is to be no more than a shade of 255 or so over the most vivid of
/// wallpapers (over a quarter of a second it was six, seen as a flicker).
/// Nothing moves meanwhile, and the pill takes the pointer already.
const FADE: Duration = Duration::from_millis(1000);
/// And how much of it a window goes on in a frame, at most: with few frames to
/// show it in, it takes longer instead of stepping.
const FADE_STEP: f32 = 1.0 / 60.0;

/// Where the pill is, once the island is folded back into it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Handover {
    /// It is the bar's, or the island is open.
    Over,
    /// The island's: the bar has not drawn its own yet.
    Asked,
    /// Going over, since the bar's first frame of it: how far into the fade the
    /// last frame of the bar was and that of the island, and whether the island
    /// still has its lens.
    Going { since: Instant, bar: f32, island: f32, lens: bool },
}

thread_local! {
    static HANDOVER: std::cell::Cell<Handover> = const { std::cell::Cell::new(Handover::Over) };
}

thread_local! {
    static BAR_PILL_W: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
}

/// The bar laid out its pill `w` wide, as it does under the open island too, or
/// none at all, that is nowhere either.
pub(crate) fn bar_pill_is(w: Option<f32>) {
    BAR_PILL_W.with(|b| b.set(w));
    if w.is_none() {
        BAR_PILL_DX.with(|b| b.set(None));
    }
}

/// How wide the bar's pill is now, whatever it shows: what the island goes back
/// to, and is to be as wide as while the bar's takes its place.
pub(crate) fn bar_pill_w() -> Option<f32> {
    BAR_PILL_W.with(std::cell::Cell::get)
}

thread_local! {
    static BAR_PILL_DX: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
    static BAR_W: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
}

/// The bar's pill is `dx` right of the middle of its window, `bar_w` wide: what
/// came beside it or left moves it, under the open island too.
pub(crate) fn bar_pill_at(dx: f32, bar_w: f32) {
    BAR_PILL_DX.with(|b| b.set(Some(dx)));
    BAR_W.with(|b| b.set(Some(bar_w)));
}

/// How far to the right the island is drawn in its window for its pill to fall on
/// the very pixels of the bar's: what is written twice while the one fades into
/// the other is to be one text. The window was `asked` for so wide, in the middle
/// of the bar's. At a fractional scale lume-comp puts it on the nearest pixel, and
/// it is a whole number of them wide: `width`, as laid out, is not what was asked,
/// and its middle is up to a pixel off the bar's.
pub(crate) fn off_the_grid(asked: f32, width: f32, scale: f32) -> f32 {
    let Some(bar_w) = BAR_W.with(std::cell::Cell::get).filter(|w| *w > asked && scale > 0.0) else { return 0.0 };
    let at = (((bar_w.round() / 2.0).floor() - (asked / 2.0).floor()) * scale).round();
    (bar_w - width) / 2.0 - at / scale
}

/// Where the bar said last ([`bar_pill_at`]).
pub(crate) fn bar_pill_dx() -> Option<f32> {
    BAR_PILL_DX.with(std::cell::Cell::get)
}

thread_local! {
    /// Where the bar's pill was on its last frame and how wide, whether it is to
    /// slide on from there, and how far its two edges are from where they are laid out.
    static BAR_PILL_WAS: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) };
    static SLIDES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static EDGES_OFF: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((0.0, 0.0)) };
}

/// What the pill says or what is beside it changes with the next layout, having
/// waited for the island to be gone: it slides there, and does not jump.
pub(crate) fn pill_slides() {
    SLIDES.with(|s| s.set(true));
}

/// On a frame of the bar's pill, now `dx` right of the middle and `w` wide: where
/// it is to slide on from, if it is to, as `(dx, w)`.
pub(crate) fn slides_from(dx: f32, w: f32) -> Option<(f32, f32)> {
    let was = BAR_PILL_WAS.with(|b| b.replace(Some((dx, w))));
    was.filter(|_| SLIDES.with(|s| s.replace(false)))
}

/// The pill's left and right edges are drawn this far from where they are laid
/// out: what is beside them goes along.
pub(crate) fn edges_are_off(off: (f32, f32)) {
    EDGES_OFF.with(|e| e.set(off));
}

/// There is no such pill in the bar now, or the island is over it: what was to
/// slide does not, and what is beside it is where it is laid out.
pub(crate) fn pill_rests() {
    SLIDES.with(|s| s.set(false));
    edges_are_off((0.0, 0.0));
}

pub(crate) fn edges_off() -> (f32, f32) {
    EDGES_OFF.with(std::cell::Cell::get)
}

/// How far into the fade the bar is, `since` its first frame of it, that was at
/// `was`.
fn faded(since: Instant, now: Instant, was: f32) -> f32 {
    let into = now.saturating_duration_since(since).saturating_sub(HOLD);
    (into.as_secs_f32() / FADE.as_secs_f32()).min(was + FADE_STEP).min(1.0)
}

/// The bar's frame at `now`, its pill over its lens. `true` while it wants
/// another one.
pub(crate) fn bar_frame(now: Instant) -> bool {
    HANDOVER.with(|h| match h.get() {
        Handover::Over => false,
        Handover::Asked => {
            h.set(Handover::Going { since: now, bar: 0.0, island: 0.0, lens: true });
            true
        }
        Handover::Going { since, bar, island, lens } => {
            // In step with the island, whichever has more frames than the
            // other: it goes on once the island is where it is.
            let bar = if island >= bar && !lens { faded(since, now, bar) } else { bar };
            h.set(Handover::Going { since, bar, island, lens });
            bar < 1.0
        }
    })
}

/// The island's frame at `now`, back in the pill. `true` while it wants another
/// one.
pub(crate) fn island_frame(now: Instant) -> bool {
    HANDOVER.with(|h| match h.get() {
        Handover::Over => false,
        Handover::Asked => true,
        Handover::Going { since, bar, lens, .. } => {
            let island = bar;
            // The bar was drawn: on this frame the lens is its own, and it all
            // counts from here.
            let since = if lens { now } else { since };
            h.set(Handover::Going { since, bar, island, lens: false });
            island < 1.0
        }
    })
}

/// The island is the bar's pill again, on this frame: it stays on screen until
/// the bar's has taken its place ([`handed_over`]).
pub(crate) fn collapsed() {
    HANDOVER.with(|h| h.set(Handover::Asked));
}

/// The island opens, or its window is gone: nothing is handed over.
pub(crate) fn opened() {
    HANDOVER.with(|h| h.set(Handover::Over));
}

/// What of the pill the bar draws, 0 to 1.
pub(crate) fn bar_share() -> f32 {
    match HANDOVER.with(std::cell::Cell::get) {
        Handover::Over => 1.0,
        Handover::Asked => 0.0,
        Handover::Going { bar, .. } => bar,
    }
}

/// What of it the island still draws, folded back into it.
pub(crate) fn island_share() -> f32 {
    match HANDOVER.with(std::cell::Cell::get) {
        Handover::Over => 0.0,
        Handover::Asked => 1.0,
        Handover::Going { island, .. } => 1.0 - island,
    }
}

/// Whether the lens goes from the island to the bar just now: said by both as
/// they are drawn, so that it does in one go.
pub(crate) fn trade() {
    let now = match HANDOVER.with(std::cell::Cell::get) {
        Handover::Over => false,
        Handover::Asked => true,
        Handover::Going { bar, .. } => bar <= 0.0,
    };
    if now {
        lens::trade();
    }
}

/// Whether the island's lens is to be under its pill, folded back into it: the
/// bar has not drawn its own yet. Past that, it would blur the bar's pill
/// itself.
pub(crate) fn island_has_lens() -> bool {
    matches!(HANDOVER.with(std::cell::Cell::get), Handover::Asked | Handover::Going { lens: true, .. })
}

/// Whether the island is back in the pill and the bar has not taken all of it.
pub(crate) fn is_between() -> bool {
    !matches!(HANDOVER.with(std::cell::Cell::get), Handover::Over) && !handed_over()
}

/// Whether the bar has begun to take its pill back, and is not done.
pub(crate) fn handing_over() -> bool {
    matches!(HANDOVER.with(std::cell::Cell::get), Handover::Going { .. }) && !handed_over()
}

/// Whether the island's window has nothing left to show.
pub(crate) fn handed_over() -> bool {
    island_share() <= 0.0
}

/// The `share` (0 to 1) of a layer of opacity `a` cut in two, one over the
/// other: what both let through is what the whole one does, whatever the cut.
pub(crate) fn part(a: f32, share: f32) -> f32 {
    match a.clamp(0.0, 1.0) {
        _ if share <= 0.0 => 0.0,
        a if share >= 1.0 => a,
        a => 1.0 - (1.0 - a).powf(share),
    }
}

/// `color`, the `share` of it.
pub(crate) fn part_of(color: Color, share: f32) -> Color {
    if share >= 1.0 { color } else { Color { a: part(color.a, share), ..color } }
}

/// How far into the fade what is written on the bar's pill is whole, under the
/// island's, which goes meanwhile.
const INK_IN: f32 = 0.5;

/// How opaque what is written on the bar's `share` of the pill is.
pub(crate) fn ink_part(share: f32) -> f32 {
    (share / INK_IN).clamp(0.0, 1.0)
}

/// The same on the island's `share` of a card of opacity `a`, over the bar's.
///
/// Both whole, the soft edges of the letters would add up: they looked bold
/// until the island was gone, and then not, from one frame to the next. So this
/// one goes as the bar's comes through its card, for a point with so much ink
/// (`edge`) to be as dark all along: with soft edges and hearts together, the name
/// and the artist weigh within 5 % of themselves. The heart of a stroke is a ninth
/// lighter halfway. In the last of it a lighter point is the one that stays, and
/// this one goes sooner: a cover's white note, drawn over its colour in both, came
/// back to white by a tenth from one frame to the next.
pub(crate) fn ink_part_over(a: f32, share: f32) -> f32 {
    let under = (1.0 - part(a, share)) * ink_part(1.0 - share);
    let edge = 0.5 + 0.24 * (share / 0.15).clamp(0.0, 1.0);
    (1.0 - under) / (1.0 - under * edge)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_colors_turn_with_the_tone() {
        let light = IslandGlass { opacity: 0.26, tone: 0.0 };
        let dark = IslandGlass { opacity: 0.26, tone: 1.0 };
        assert_eq!(light.card(0.0), Color::from_rgba(gray(false), gray(false), gray(false), 0.26));
        let card = dark.card(0.0);
        assert!((card.r - gray(true)).abs() < 1e-6 && (card.a - 0.26).abs() < 1e-6);
        if crate::surfaces::kit::nevoa() {
            // The palette's, whole, each of its side.
            for (glass, dark) in [(light, false), (dark, true)] {
                let (p, opaque) = (side(dark), IslandGlass { opacity: 1.0, ..glass });
                assert_eq!((glass.fg(), opaque.fg_muted()), (p.fg, p.fg_subtle), "dark {dark}");
                assert_eq!((p.fg.a, p.fg_subtle.a), (1.0, 1.0));
            }
        } else {
            assert_eq!(dark.fg(), Color::WHITE);
            assert!((dark.fg_muted().a - 0.70).abs() < 1e-6 && (light.fg_muted().a - 0.74).abs() < 1e-6);
        }
        assert!(!light.dark() && dark.dark());
        let half = IslandGlass { opacity: 0.26, tone: 0.5 };
        assert!((half.fg().r - (light.fg().r + dark.fg().r) / 2.0).abs() < 1e-6);
    }

    /// What is written on the pill reads over anything, as clear as the owner
    /// has it (0.74) and more opaque; and its card is the material's gray, for
    /// which lume-comp tints what is behind.
    #[test]
    fn in_nevoa_the_pills_secondary_ink_reads_over_anything() {
        use lume_ui::palette::{READS, atop, contrast};
        if !crate::surfaces::kit::nevoa() {
            return;
        }
        for (tone, dark) in [(0.0, false), (1.0, true)] {
            assert_eq!((gray(dark) * 255.0).round(), if dark { 31.0 } else { 255.0 });
            for opacity in [0.74, 0.8, 0.86, 0.92, 1.0] {
                let glass = IslandGlass { opacity, tone };
                for (what, ink) in [("main", glass.fg()), ("secondary", glass.fg_muted()), ("faint", glass.fg_faint())] {
                    let least = [Color::BLACK, Color::WHITE].map(|behind| contrast(ink, atop(glass.card(0.0), behind)));
                    let least = least[0].min(least[1]);
                    println!("ISLAND dark {dark} {opacity} {what} {ink:?} {least:.2}");
                    assert!(least >= READS, "dark {dark}, {opacity}: {what} {least}");
                }
                let card = side(dark).sheet.card;
                for (what, ink) in [("secondary", glass.open_muted().0), ("faint", glass.open_muted().1)] {
                    let grounds = [Color::BLACK, Color::WHITE].map(|behind| atop(glass.card(0.0), behind));
                    let least = grounds.iter().flat_map(|g| [contrast(ink, *g), contrast(ink, atop(card, *g))]).fold(f64::MAX, f64::min);
                    println!("ISLAND open dark {dark} {opacity} {what} {ink:?} {least:.2}");
                    assert!(least >= READS, "open, dark {dark}, {opacity}: {what} {least}");
                }
            }
        }
    }

    /// The Buds' green over the pill at 0.74, at rest and under the pointer,
    /// whatever is behind it; the set's own does not read over the other end.
    #[test]
    fn in_nevoa_the_buds_green_reads_over_anything_and_stays_green() {
        if !crate::surfaces::kit::nevoa() {
            return;
        }
        for tone in [0.0, 1.0] {
            let glass = IslandGlass { opacity: 0.74, tone };
            let ink = glass.success();
            assert!(ink.g > ink.r + 0.1 && ink.g > ink.b + 0.1, "tone {tone}: {ink:?}");
            let own = side(tone > 0.5).success;
            let mut short = false;
            for step in 0..=20 {
                let wall = step as f32 / 20.0;
                for extra in [0.0, 0.06] {
                    let ground = lume_ui::palette::atop(glass.card(extra), Color::from_rgb(wall, wall, wall));
                    let of = |ink: Color| lume_ui::palette::contrast(ink, ground);
                    assert!(of(ink) >= 4.49, "tone {tone} over {wall}: {}", of(ink));
                    short |= of(own) < 4.5;
                }
            }
            assert!(short, "tone {tone}: the set's own would do");
        }
    }

    fn drawn(draw: impl FnOnce()) -> Option<Lens> {
        lens::begin(cosmic::iced::window::Id::unique());
        draw();
        lens::end().and_then(|drawn| drawn.lens)
    }

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rectangle {
        Rectangle { x, y, width, height }
    }

    #[test]
    fn the_edge_is_lit_inside_its_rim() {
        let card = rect(100.0, 5.0, 220.0, 30.0);
        // At 1.6 a physical pixel is 0.625 logical ones.
        let (lit, radius) = edge_of(card, 16.0, false, 1.6);
        assert_eq!(lit, rect(100.625, 5.625, 218.75, 28.75));
        assert_eq!(radius, 15.375);
        // A notch's square top corners are above the screen: so is its light.
        let (lit, radius) = edge_of(card, 16.0, true, 1.6);
        assert_eq!((lit.x, lit.width, lit.y + lit.height), (100.625, 218.75, 34.375));
        assert_eq!(lit.y, -10.375, "a radius and a pixel above its rim");
        assert_eq!(radius, 15.375);
        // Smaller than its rim: nothing inside, nothing to light.
        let (lit, _) = edge_of(rect(0.0, 0.0, 1.0, 1.0), 0.5, false, 1.0);
        assert_eq!((lit.width, lit.height), (0.0, 0.0));
        // Off the grid, on it, as the card at rest.
        let (lit, _) = edge_of(rect(100.3, 4.1, 220.45, 32.2), 15.37, false, 1.6);
        for v in [lit.x, lit.y, lit.x + lit.width, lit.y + lit.height] {
            assert!(((v * 1.6) - (v * 1.6).round()).abs() < 1e-3, "{v}");
        }
    }

    /// In the set `nevoa` the pill, the open island and the dormant handle
    /// have the line of every sheet, laid over their card, and not the white
    /// rim of today's; and no light is drawn on it ([`draw_edge`]).
    #[test]
    fn in_nevoa_the_edge_is_the_sheets_line() {
        if !crate::surfaces::kit::nevoa() {
            return;
        }
        for (tone, dark) in [(0.0, false), (1.0, true)] {
            let line = side(dark).sheet.line;
            let glass = IslandGlass { opacity: 0.74, tone };
            let card = glass.card(0.0);
            let rim = glass.rim();
            assert_eq!(rim, lume_ui::palette::atop(line, card), "dark {dark}");
            assert!(dark || rim.r < card.r, "on the light glass it is darker than the card");
            let handle = Handle::of(Some(glass), dark);
            assert_eq!(handle.edge, lume_ui::palette::atop(line, handle.fill), "the handle, dark {dark}");
            let mut r = Recorder::default();
            draw_edge(&mut r, rect(300.0, 4.0, 220.0, 32.0), 15.0, false, tone, 1.6, false, 1.0);
            assert_eq!((r.images, r.opacities.len()), (0, 0));
        }
    }

    /// What the edge draws: nothing but its images, counted, and its fades.
    #[derive(Default)]
    struct Recorder {
        images: usize,
        opacities: Vec<f32>,
    }

    impl cosmic::iced::core::renderer::Renderer for Recorder {
        fn start_layer(&mut self, _bounds: Rectangle) {}
        fn end_layer(&mut self) {}
        fn start_transformation(&mut self, _transformation: cosmic::iced::Transformation) {}
        fn end_transformation(&mut self) {}
        fn fill_quad(&mut self, _quad: cosmic::iced::core::renderer::Quad, _background: impl Into<cosmic::iced::Background>) {}
        fn reset(&mut self, _new_bounds: Rectangle) {}
        fn start_opacity(&mut self, opacity: f32) {
            self.opacities.push(opacity);
        }
        fn allocate_image(
            &mut self,
            _handle: &cosmic::iced::core::image::Handle,
            _callback: impl FnOnce(Result<cosmic::iced::core::image::Allocation, cosmic::iced::core::image::Error>) + Send + 'static,
        ) {
        }
    }

    impl cosmic::iced::core::image::Renderer for Recorder {
        type Handle = cosmic::iced::core::image::Handle;
        fn load_image(
            &self,
            _handle: &Self::Handle,
        ) -> Result<cosmic::iced::core::image::Allocation, cosmic::iced::core::image::Error> {
            Err(cosmic::iced::core::image::Error::Empty)
        }
        fn measure_image(&self, _handle: &Self::Handle) -> Option<cosmic::iced::Size<u32>> {
            None
        }
        fn draw_image(&mut self, _image: cosmic::iced::core::image::Image, _bounds: Rectangle, _clip: Rectangle) {
            self.images += 1;
        }
    }

    /// Opens the island out of its pill and closes it back, drawing its edge
    /// on every frame as the island does, at 1.6 and 60 Hz.
    fn open_and_close(r: &mut Recorder, now: &mut std::time::Instant) {
        use super::super::morph::{Feel, Morph, Pill};
        use crate::topbar::IslandPhysics;
        let pill = Pill { w: 220.0, h: 32.0, r: 15.0, y: 0.0, dx: 12.0 };
        let mut morph = Morph::open(pill, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        let frame = |r: &mut Recorder, morph: &mut Morph, now: &mut std::time::Instant| {
            let mut frames = 0;
            while morph.is_moving() {
                *now += std::time::Duration::from_secs_f64(1.0 / 60.0);
                morph.advance(*now, 236.0);
                let s = morph.shape(236.0);
                let card = rect(700.0 + s.dx - s.w / 2.0, 4.0 + s.y, s.w, s.h);
                draw_edge(r, card, s.r, false, 1.0, 1.6, morph.is_moving(), s.p);
                frames += 1;
                assert!(frames < 600, "never at rest");
            }
        };
        frame(r, &mut morph, now);
        morph.close(pill);
        frame(r, &mut morph, now);
    }

    /// Opening and closing the island rasterizes the light of its edge once:
    /// the second time it is all kept, and so are a popup's pieces.
    #[test]
    fn the_island_rasterizes_its_edge_once() {
        if crate::surfaces::kit::nevoa() {
            let mut r = Recorder::default();
            open_and_close(&mut r, &mut std::time::Instant::now());
            assert_eq!(r.images, 0, "no light on any edge");
            return;
        }
        let mut r = Recorder::default();
        let mut now = std::time::Instant::now();
        let soft = lume_ui::relief::Lens::raised(1.0).with_edge(lume_ui::relief::Edge::Soft);
        let popup = |r: &mut Recorder| lume_ui::relief::draw_lens(r, rect(400.0, 60.0, 360.0, 420.0), 16.0, soft, 1.6);
        popup(&mut r);
        let (_, before) = lume_ui::relief::lens_pieces();
        open_and_close(&mut r, &mut now);
        let (kept, first) = lume_ui::relief::lens_pieces();
        let first = first - before;
        eprintln!("the first opening and closing made {first} pieces, {kept} kept");
        assert!(r.images > 0, "the edge is drawn");
        assert!(first <= 160, "{first} pieces for an opening");
        for _ in 0..5 {
            open_and_close(&mut r, &mut now);
        }
        let (_, after) = lume_ui::relief::lens_pieces();
        assert_eq!(after - before, first, "nothing new after the first time");
        popup(&mut r);
        assert_eq!(lume_ui::relief::lens_pieces().1 - before, first, "the popup's pieces are still kept");
    }

    /// Out of the dormant handle the light comes with the pill, not at once;
    /// and a notch's top corners, above the screen, are not even made.
    #[test]
    fn the_edge_grows_out_of_the_handle_and_hangs_from_the_top() {
        if crate::surfaces::kit::nevoa() {
            return;
        }
        let soft = |r: &mut Recorder, notch: bool, grown: f32| {
            let before = r.images;
            draw_edge(r, rect(300.0, 0.0, 220.0, 32.0), 15.0, notch, 1.0, 1.6, false, grown);
            r.images - before
        };
        let mut r = Recorder::default();
        assert_eq!(soft(&mut r, false, 0.0), 0, "the handle has no light");
        let floating = soft(&mut r, false, 0.5);
        assert!(floating > 0);
        assert_eq!(r.opacities.last().copied(), Some(0.5));
        let notch = soft(&mut r, true, 1.0);
        assert!(notch < floating, "{notch} pieces for a notch, {floating} floating");
    }

    fn cfg(transparency: f32) -> Option<IslandGlassConfig> {
        Some(IslandGlassConfig { transparency, ..IslandGlassConfig::default() })
    }

    /// R-25A: opaque, the island takes the theme's tone, whatever lume-comp
    /// last told; through 0.99 → 1.0 → the theme turning → 0.26, the tone
    /// told before is never used again, and back on a lens it is the
    /// theme's until lume-comp tells it.
    #[test]
    fn opaque_it_takes_the_theme_s_tone_and_forgets_the_lens_s() {
        for (ns, theme_from, told) in [("test_opaca_a/lens", false, true), ("test_opaca_b/lens", true, false)] {
            let tone = |t: f32, dark| IslandGlass::tone_of(cfg(t).unwrap(), ns, dark);
            let as_f = |dark: bool| if dark { 1.0 } else { 0.0 };
            // At 0.99 lume-comp measured the other tone than the theme's.
            lume_ui::tone::set(ns, told, std::time::Duration::ZERO);
            assert_eq!(tone(0.99, theme_from), as_f(told));
            // Opaque: the theme's, even before what was told is forgotten.
            assert_eq!(tone(1.0, theme_from), as_f(theme_from));
            assert!(!lensing_changed(cfg(0.99), cfg(1.0), &[ns]));
            assert_eq!(lume_ui::tone::of(ns), None);
            assert_eq!(tone(1.0, theme_from), as_f(theme_from));
            // The theme turns while it is opaque: it follows.
            let theme_to = !theme_from;
            assert_eq!(tone(1.0, theme_to), as_f(theme_to));
            // Back to 26 %: the theme's until lume-comp tells, and it is asked to.
            assert!(lensing_changed(cfg(1.0), cfg(0.26), &[ns]));
            assert_eq!(tone(0.26, theme_to), as_f(theme_to));
            lume_ui::tone::set(ns, told, std::time::Duration::ZERO);
            assert_eq!(tone(0.26, theme_to), as_f(told));
            lume_ui::tone::forget(ns);
        }
    }

    fn told(namespace: &str, dark: bool) -> lume_shell_core::monitors::lume_wm::PopupTone {
        lume_shell_core::monitors::lume_wm::PopupTone { namespace: namespace.into(), dark, target: 0.0, luma: None, fade_ms: 0 }
    }

    /// R-25A B2: answers that come out of order, late, or after a newer tone
    /// are not taken.
    #[test]
    fn only_the_answer_to_the_last_question_is_taken_and_never_over_a_newer_tone() {
        let (bar, island) = ("test_pergunta_a/lens", "test_pergunta_b/lens");
        let lenses = (bar, island);
        let answer = |dark| vec![told(bar, dark), told(island, dark), told("lume_control_centre", dark)];
        let forget = || {
            lume_ui::tone::forget(bar);
            lume_ui::tone::forget(island);
        };
        let mut ask = LensAsk::default();

        // Back to a lens twice before the first answer came: the first is old.
        forget();
        let first = ask.ask();
        let second = ask.ask();
        assert!(!ask.answer(first, &answer(false), cfg(0.26), true, lenses), "an older question's");
        assert_eq!(lume_ui::tone::of(bar), None);
        assert!(ask.answer(second, &answer(true), cfg(0.26), true, lenses));
        assert_eq!((lume_ui::tone::of(bar), lume_ui::tone::of(island)), (Some(1.0), Some(1.0)));
        assert_eq!(lume_ui::tone::of("lume_control_centre"), None, "only the island's lenses");
        // The same answer again, or a late one, after it was answered: nothing.
        lume_ui::tone::set(bar, false, std::time::Duration::ZERO);
        assert!(!ask.answer(second, &answer(true), cfg(0.26), true, lenses));
        assert_eq!(lume_ui::tone::of(bar), Some(0.0));

        // lume-comp told a tone live before the answer came: the answer is older.
        forget();
        let asked = ask.ask();
        lume_ui::tone::set(bar, true, std::time::Duration::ZERO);
        assert!(ask.answer(asked, &answer(false), cfg(0.26), true, lenses), "the island's still unknown");
        assert_eq!(lume_ui::tone::of(bar), Some(1.0), "not over the live one");
        assert_eq!(lume_ui::tone::of(island), Some(0.0));

        // The theme turned while it was asked: asked again, and only that one is taken.
        forget();
        let before = ask.ask();
        let after = ask.again().expect("asked again");
        assert!(!ask.answer(before, &answer(false), cfg(0.26), true, lenses), "from before the theme turned");
        assert_eq!(lume_ui::tone::of(bar), None);
        assert!(ask.answer(after, &answer(true), cfg(0.26), true, lenses));
        assert_eq!(lume_ui::tone::of(bar), Some(1.0));
        assert_eq!(ask.again(), None, "nothing on its way: nothing to ask again");

        // Off a lens before it came: not waited for, not asked again, not taken.
        let asked = ask.ask();
        ask.cancel();
        assert_eq!(ask.again(), None);
        assert!(!ask.answer(asked, &answer(true), cfg(0.26), true, lenses));

        // Opaque again (or blur off) when it comes: not taken.
        forget();
        let asked = ask.ask();
        assert!(!ask.answer(asked, &answer(true), cfg(1.0), true, lenses));
        assert!(!ask.answer(asked, &answer(true), None, true, lenses));
        assert_eq!(lume_ui::tone::of(bar), None);

        // The island closed while it was asked: only the pill's.
        let asked = ask.ask();
        assert!(ask.answer(asked, &answer(true), cfg(0.26), false, lenses));
        assert_eq!((lume_ui::tone::of(bar), lume_ui::tone::of(island)), (Some(1.0), None));
        forget();
    }

    #[test]
    fn lensing_reads_what_settings_has() {
        let read = |v| Lensing::of(Some(IslandGlassConfig::from_json(&v)));
        assert_eq!(read(serde_json::json!({"island_transparency": 1.0})), Lensing::Opaque);
        assert_eq!(read(serde_json::json!({"island_transparency": 3})), Lensing::Opaque, "above 1 is 1");
        assert_eq!(read(serde_json::json!({"island_transparency": "x"})), Lensing::Lens, "not a number: the default");
        assert_eq!(read(serde_json::json!({"island_transparency": 0.99})), Lensing::Lens);
        assert_eq!(Lensing::of(cfg(f32::NAN)), Lensing::Opaque, "never a lens of nothing");
        assert_eq!(Lensing::of(None), Lensing::None);
        // Blur off and on again: forgotten and asked again, as any lens that comes back.
        let ns = "test_opaca_c/lens";
        lume_ui::tone::set(ns, true, std::time::Duration::ZERO);
        assert!(!lensing_changed(cfg(0.5), None, &[ns]));
        assert_eq!(lume_ui::tone::of(ns), None);
        assert!(lensing_changed(None, cfg(0.5), &[ns]));
        assert!(!lensing_changed(cfg(0.5), cfg(0.6), &[ns]), "the same lens: nothing");
    }

    #[test]
    fn a_floating_lens_is_its_shape() {
        let area = rect(0.0, 0.0, 568.0, 552.0);
        let shape = rect(174.0, 5.0, 220.0, 30.0);
        let lens = drawn(|| set_lens(area, shape, 15.0, false)).expect("a lens");
        assert_eq!(lens, Lens { area, rect: shape, radius: 15.0 });
    }

    /// A notch's lens goes up past the area by its radius: its top corners
    /// are not drawn, and its top is square.
    #[test]
    fn a_notch_leaves_its_top_corners_above_the_area() {
        let window = rect(0.0, 0.0, 568.0, 552.0);
        let area = island_area(window, 0.0, true);
        assert_eq!(area, window);
        let shape = rect(174.0, 0.0, 220.0, 32.0);
        let lens = drawn(|| set_lens(area, shape, 14.0, true)).expect("a lens");
        assert_eq!(lens.rect, rect(174.0, -14.0, 220.0, 46.0));
        assert_eq!(lens.area, area);
        // The capsule's top at rest is where the area starts, however the
        // capsule moves.
        assert_eq!(island_area(rect(0.0, 0.0, 568.0, 552.0), 4.0, true), rect(0.0, 4.0, 568.0, 548.0));
        assert_eq!(island_area(window, 4.0, false), window);
    }

    /// The pill's area stays as it is while the pill swells and says
    /// another thing in it: nothing is captured again.
    #[test]
    fn the_pills_area_stays_while_it_changes() {
        for notch in [false, true] {
            let at = |width: f32, height: f32| rect(1280.0 - width / 2.0, if notch { 0.0 } else { 19.0 - height / 2.0 }, width, height);
            let area = pill_area(at(220.0, 32.0), notch);
            assert_eq!(area, pill_area(at(236.0, 34.2), notch), "swelling");
            assert_eq!(area, pill_area(at(140.0, 32.0), notch), "another thing");
            assert_eq!(area.y, if notch { 0.0 } else { 19.0 - PILL_BAND_H / 2.0 });
            assert!(area.x <= 1280.0 - 118.0 && area.x + area.width >= 1280.0 + 118.0);
            // Only a pill wider than the band takes it along.
            assert!(pill_area(at(470.0, 32.0), notch).width > area.width);
        }
    }

    /// The island goes only once the bar's pill, whose lens it waits for, has
    /// taken over; and what the bar drew before counts for nothing.
    #[test]
    fn the_island_hands_over_once_the_bar_drew_its_pill() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        opened();
        assert!(!bar_frame(at(0)));
        assert_eq!(bar_share(), 1.0);
        collapsed();
        assert!(!handed_over() && island_has_lens() && bar_share() == 0.0, "drawn before it went back into the pill");
        assert!(island_frame(at(300)) && !handed_over(), "the bar is late");
        assert!(bar_frame(at(300)));
        // Late, the island keeps its lens, and nothing goes over without it.
        assert!(bar_frame(at(310)) && bar_frame(at(380)) && island_has_lens() && bar_share() == 0.0);
        // Its lens takes the island's place, and nothing else yet.
        assert!(island_frame(at(384)) && !island_has_lens() && bar_frame(at(400)));
        assert!(bar_share() == 0.0 && island_share() == 1.0);
        assert!(bar_frame(at(430)) && island_frame(at(430)));
        assert!(!island_has_lens() && bar_share() <= FADE_STEP && bar_share() > 0.0 && (bar_share() + island_share() - 1.0).abs() < 1e-6);
        // However few the frames, none is a step; and more of them on one of
        // the two do not take it ahead.
        for n in 0..5 {
            bar_frame(at(440 + n));
        }
        assert!(2.0 * FADE_STEP - bar_share() > -1e-6);
        for n in 0..5 {
            island_frame(at(450 + n));
        }
        assert!((bar_share() + island_share() - 1.0).abs() < 1e-6);
        let more = (1..90).take_while(|n| bar_frame(at(430 + 90 * n)) & island_frame(at(430 + 90 * n))).count();
        // Sixty steps in all: the first one or two above were shorter, so soon
        // after the lens went over, and the last is what is left.
        assert_eq!(more, 59);
        assert!(handed_over() && bar_share() == 1.0);
        opened();
        assert!(handed_over() && bar_share() == 1.0);
    }

    /// What is written on the pill weighs the same all along, with either window
    /// a frame late: the edges of the letters do not add up, to be gone at once
    /// with the island, and the heart of a stroke does not fade away.
    #[test]
    fn what_is_written_weighs_the_same_all_along() {
        for a in [0.2, 0.74, 0.86, 1.0] {
            for late in [-1.0, 0.0, 1.0] {
                let seen = |ink: f32, n: i32| {
                    let bar = n as f32 * FADE_STEP;
                    let island = 1.0 - (bar + late * FADE_STEP).clamp(0.0, 1.0);
                    let over = if island > 1e-6 { ink_part_over(a, island) } else { 0.0 };
                    let under = (1.0 - part(a, island)) * ink_part(bar);
                    1.0 - (1.0 - over * ink) * (1.0 - under * ink)
                };
                let mut last = [0.5, 1.0];
                for n in 0..=60 {
                    let [edge, heart] = [0.5, 1.0].map(|ink| seen(ink, n));
                    assert!((0.49..0.57).contains(&edge), "an edge {edge} on {a}, {n}, {late}");
                    assert!(heart > 0.87, "a heart {heart} on {a}, {n}, {late}");
                    assert!((edge - last[0]).abs() < 0.02 && (heart - last[1]).abs() < 0.035, "{last:?} to {edge} {heart} on {a}, {n}, {late}");
                    last = [edge, heart];
                }
                assert!((last[0] - 0.5).abs() < 0.02 && last[1] > 0.96, "{last:?} on {a}, {late}");
            }
        }
    }

    /// A cover's white note is drawn over its colour, in both windows: it fades by
    /// more than a letter does, and comes back to white little by little too.
    #[test]
    fn the_note_on_a_cover_comes_back_little_by_little() {
        for a in [0.2, 0.5, 0.74] {
            for late in [-1.0, 0.0, 1.0] {
                // The note and the colour beside it, black on a card of 0.8.
                let seen = |n: i32| {
                    let bar = n as f32 * FADE_STEP;
                    let island = 1.0 - (bar + late * FADE_STEP).clamp(0.0, 1.0);
                    let over = if island > 1e-6 { ink_part_over(a, island) } else { 0.0 };
                    let (cover, under) = (part(a, island), ink_part(bar));
                    let drawn = |ink: f32, ground: [f32; 2]| {
                        let color = ground.map(|g| g * (1.0 - ink));
                        [ink + (1.0 - ink) * color[0], color[1]]
                    };
                    let bar = drawn(under, [0.8; 2]).map(|c| cover * 0.8 + (1.0 - cover) * c);
                    let [note, color] = drawn(over, bar);
                    note - color
                };
                for n in 0..=60 {
                    let (now, last) = (seen(n), if n == 0 { 1.0 } else { seen(n - 1) });
                    assert!(now > 0.55 && (now - last).abs() < 0.075, "{last} to {now} on {a}, {n}, {late}");
                }
            }
        }
    }

    /// The island's window, in the middle of the bar's, is off the pixels of a
    /// fractional scale, and a whole number of them wide: its pill makes up for it.
    #[test]
    fn the_island_s_pill_falls_on_the_pixels_of_the_bar_s() {
        assert_eq!(off_the_grid(568.0, 567.75, 4.0 / 3.0), 0.0, "no bar to match");
        for (bar_w, scale) in [(1440.0, 4.0 / 3.0), (1536.0, 1.25), (1707.0, 1.5), (1920.0, 1.0), (1200.0, 1.6), (1800.0, 16.0 / 15.0)] {
            // As wide as laid out: so many pixels, either way.
            for pixels in [(568.0_f32 * scale).floor(), (568.0_f32 * scale).round(), (568.0_f32 * scale).ceil()] {
                bar_pill_at(0.0, bar_w);
                let width = pixels / scale;
                let by = off_the_grid(568.0, width, scale);
                // Where lume-comp puts the window, and the middle of the island and of the bar, on screen.
                let window = (((bar_w / 2.0_f32).floor() - 284.0) * scale).round();
                let (island, bar) = (window + (width / 2.0 + by) * scale, bar_w / 2.0 * scale);
                assert!((island - bar).abs() < 1e-3, "{bar_w} at {scale}, {pixels} pixels: {by}");
                assert!(by.abs() * scale <= 1.0 + 1e-3 || bar_w % 2.0 > 0.0, "{by}");
                assert!(scale != 1.0 || by == 0.0, "nothing at a whole scale");
            }
        }
        // The owner's, as recorded: 757 pixels, half of one to the left of the bar's middle.
        bar_pill_at(0.0, 1440.0);
        assert!((off_the_grid(568.0, 567.75, 4.0 / 3.0) - 0.375).abs() < 1e-3);
        BAR_W.with(|b| b.set(None));
        BAR_PILL_DX.with(|b| b.set(None));
    }

    /// Cut in two and laid one over the other, a card is as opaque as whole.
    #[test]
    fn a_card_cut_in_two_is_as_opaque() {
        for a in [0.0, 0.2, 0.74, 0.86, 1.0] {
            assert_eq!((part(a, 0.0), part(a, 1.0)), (0.0, a));
            for n in 0..=20 {
                let k = n as f32 / 20.0;
                let through = (1.0 - part(a, k)) * (1.0 - part(a, 1.0 - k));
                assert!((1.0 - through - a).abs() < 1e-5, "{a} at {k}");
            }
        }
    }
}
