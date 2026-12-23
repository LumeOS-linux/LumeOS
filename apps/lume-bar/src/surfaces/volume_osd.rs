//! The volume OSD, as macOS Tahoe's: a capsule under the bar's right end
//! (lume_ui::glass, opaque), the speaker's SF Symbol on the left and a thin
//! rounded bar filled to the level. It shows by itself for 0.8 s when the
//! default output's volume or mute CHANGES, whatever changed it (a key, the
//! headset, a slider: all of them end in PipeWire), on the focused monitor;
//! no input, no keyboard. Hidden while a surface that already shows the
//! volume is open (the Control Center, the Sound popover).
//!
//! Also the machinery both OSDs share ([`Osd`], [`card`]): the brightness
//! OSD is this one's twin.
//!
//! A piece (docs/pieces.md): it shows only while settings.json `rust_owns`
//! lists `osd-volume` (`osd-brightness` for its twin); the QML OSD then
//! stands down.

use std::cell::Cell;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::platform_specific::shell::commands::layer_surface::Anchor;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::{Alignment, Border, Color, Length, Padding, Rectangle, Shadow, Size, Vector, mouse};
use cosmic::widget::{self, container, text};
use lume_ui::anim::{self, Reveal};
use lume_ui::text::{self as ui_text, Style as TextStyle};

use super::{Geometry, Overlay, OverlayCx, Screen, Shared};
use crate::{BAR_H, Look};

/// Tactile Cards Dynamic Island HUD morph capsule (matches `.di-pill.m-hud` in `docs/dynamic-island-lume.html`).
const CARD_W: f32 = 292.0;
const CARD_H: f32 = 42.0;
const CARD_PAD_X: f32 = 12.0;
const ICO_WELL: f32 = 26.0;
const SYMBOL_SIZE: f32 = 13.5;
const SYMBOL_GAP: f32 = 9.0;
const BAR_THICK: f32 = 5.5;
const VAL_W: f32 = 38.0;
/// Gap below the 32 px topbar (aligns with Dynamic Island expanded `top: 38px`).
const GAP: f32 = 6.0;
/// Room for the shadow around and below the card, until the new look:
/// [`room`].
const BLEED: f32 = 32.0;
const BLEED_BELOW: f32 = 36.0;
/// From the layer to the screen's right edge, in the corner.
const CORNER: f32 = 12.0;

/// Room at the card's sides for its shadow, and under it: the new look's
/// sheet casts what the other cards' do.
fn room() -> (f32, f32) {
    if super::kit::nevoa() { super::bleed() } else { (BLEED, BLEED_BELOW) }
}

/// How long it stays after the last change (800 since 2026-11-26).
const HOLD: Duration = Duration::from_millis(800);
/// A starting shell reads the first volume as a change from 0: nothing
/// shows until the output has been there this long.
const SETTLE: Duration = Duration::from_millis(1000);
/// A card not drawn this long after it was asked for comes in anyway.
const CLOCK_WAIT: Duration = Duration::from_millis(400);

/// The focused monitor's connector name, from Hyprland.
pub(super) fn focused(shared: &Shared) -> Option<String> {
    shared.sv.hypr.monitors.iter().find(|m| m.focused).map(|m| m.name.clone())
}

/// What both OSDs share: where the card shows, its fade, its hold.
#[derive(Default)]
pub(super) struct Osd {
    /// The screen it shows on now (or showed on last).
    output: Option<String>,
    /// Every screen it showed on: its layer there stays made (parked 1 × 1
    /// when hidden), so the next show does not pay for a new surface.
    warm: Vec<String>,
    reveal: Option<Reveal>,
    /// An entrance asked for then and not started: its clock runs from the
    /// card's first drawing at its size. Counted from the show, the layer's
    /// resize and first frame ate it and the card popped in.
    waiting: Option<Instant>,
    /// The card was drawn at its size since the last frame (see [`Drawn`]).
    drawn: Cell<bool>,
    animations: bool,
    /// False = TopCenter under Dynamic Island (default); true = TopRight corner.
    corner_hud: bool,
    /// Fires the liquid swallow pulse on the Dynamic Island as the HUD pulls up into it.
    absorb_pending: bool,
    /// The card's look, read at the show.
    look: Option<Look>,
    /// Bumped on every show: a hold timer only hides the card if no change
    /// came since it started.
    epoch: u64,
}

impl Osd {
    /// A change to show: on the focused monitor, for HOLD from now. Returns
    /// the epoch to hand back with the hide.
    pub(super) fn show(&mut self, shared: &Shared) -> Option<u64> {
        let screen = focused(shared)?;
        let moved = self.output.as_deref() != Some(screen.as_str());
        if !self.warm.contains(&screen) {
            self.warm.push(screen.clone());
        }
        self.corner_hud = !shared.config.island_huds;
        // A card already in (or coming in) on that screen stays; one fading
        // out, or on another screen, comes in again.
        if moved || !self.reveal.is_some_and(|r| r.opening()) {
            self.animations = shared.animations;
            self.look = Some(shared.look);
            self.reveal = Some(self.entrance());
            self.waiting = Some(Instant::now());
            self.drawn.set(false);
        }
        self.output = Some(screen);
        self.epoch += 1;
        Some(self.epoch)
    }

    /// The hold for `epoch` is over: fade out if nothing came since, and
    /// park once the fade is done.
    pub(super) fn hide<M: Send + 'static>(&mut self, epoch: u64, settle: fn(u64) -> M) -> Task<M> {
        if epoch != self.epoch {
            return Task::none();
        }
        // Never drawn: it leaves from nothing.
        if self.waiting.take().is_some() {
            self.reveal = Some(self.entrance());
        }
        let Some(r) = &mut self.reveal else { return Task::none() };
        r.close();
        if !self.corner_hud && self.animations {
            self.absorb_pending = true;
        }
        let out = Duration::from_millis(anim::POPUP_OUT + 20);
        cosmic::iced::Task::future(tokio::time::sleep(out)).map(move |()| cosmic::Action::App(settle(epoch)))
    }

    /// Gone at once (a surface that shows the same level opened).
    pub(super) fn drop_now(&mut self) {
        self.reveal = None;
        self.waiting = None;
    }

    fn entrance(&self) -> Reveal {
        Reveal::open_with(anim::POPUP_IN, 0, anim::POPUP_OUT, self.animations)
    }

    /// A frame went by: the entrance starts once the card was drawn.
    pub(super) fn frame(&mut self) {
        let Some(asked) = self.waiting else { return };
        let drawn = self.drawn.replace(false);
        if drawn || asked.elapsed() >= CLOCK_WAIT {
            log::debug!("osd: entrance starts {} ms after the show (drawn: {drawn})", asked.elapsed().as_millis());
            self.waiting = None;
            self.reveal = Some(self.entrance());
        }
    }

    pub(super) fn outputs(&self) -> Vec<String> {
        self.warm.clone()
    }

    pub(super) fn is_shown(&self) -> bool {
        self.reveal.is_some_and(|r| !r.done_closing())
    }

    pub(super) fn shown_on(&self, output: &str) -> bool {
        self.output.as_deref() == Some(output) && self.is_shown()
    }

    pub(super) fn blur_region(&self, _output: &str, _geometry: Geometry) -> Option<Vec<Rectangle>> {
        None
    }

    pub(super) fn take_absorbed(&mut self) -> bool {
        if self.absorb_pending && self.reveal.is_some_and(|r| !r.opening() && r.value().0 <= 0.65) {
            self.absorb_pending = false;
            true
        } else {
            false
        }
    }

    pub(super) fn motion_offset_scale(&self, opacity: f32) -> (f32, f32) {
        let opening = self.reveal.is_none_or(|r| r.opening());
        let inv = (1.0 - opacity).clamp(0.0, 1.0);
        if opening {
            (-16.0 * inv, 0.82 + 0.18 * opacity)
        } else {
            (-36.0 * inv, 1.0 - 0.46 * inv)
        }
    }

    pub(super) fn set_island_hud(&mut self, on: bool) {
        self.corner_hud = !on;
    }

    /// Top-center directly under the Dynamic Island (or top-right corner when
    /// `island_huds` is disabled); the card and its shadow while shown, parked
    /// 1 × 1 otherwise.
    pub(super) fn geometry(&self, screen: &Screen) -> Geometry {
        let top = if screen.bar { BAR_H as i32 } else { 0 };
        if !self.shown_on(&screen.name) {
            return Geometry { anchor: Anchor::TOP | Anchor::LEFT, margin: (top, 0, 0, 0), size: (1, 1) };
        }
        let (side, below) = room();
        let w = (CARD_W + 2.0 * side).ceil();
        let h = (GAP + CARD_H + below).ceil();
        if !self.corner_hud {
            Geometry { anchor: Anchor::TOP, margin: (top, 0, 0, 0), size: (w as u32, h as u32) }
        } else {
            // The card stays where it is, however wide its shadow's room.
            let right = (CORNER + BLEED - side).round() as i32;
            Geometry { anchor: Anchor::TOP | Anchor::RIGHT, margin: (top, right, 0, 0), size: (w as u32, h as u32) }
        }
    }

    /// Frames only while the card waits for its first drawing or fades,
    /// none during the hold.
    pub(super) fn animating(&self) -> bool {
        self.waiting.is_some() || self.reveal.is_some_and(|r| r.running())
    }

    /// The fade for `epoch` is done: forget it (the sync after this message
    /// parks the layer).
    pub(super) fn settle(&mut self, epoch: u64) {
        if epoch == self.epoch && self.reveal.is_some_and(|r| r.done_closing()) {
            self.reveal = None;
        }
    }

    /// While the entrance waits, all but transparent: that first drawing
    /// makes everything ready, unseen.
    pub(super) fn opacity(&self, output: &str) -> Option<f32> {
        self.shown_on(output).then(|| match self.waiting {
            Some(_) => 0.004,
            None => self.reveal.map_or(0.0, |r| r.value().0),
        })
    }

    /// The card with what tells when it was drawn at its size, paced by its own window.
    pub(super) fn watch<'a, M: Clone + 'static>(&'a self, card: Element<'a, M>, busy: bool, step: M) -> Element<'a, M> {
        let content: Element<'a, M> = if self.waiting.is_none() {
            card
        } else {
            cosmic::iced::widget::stack([card, Element::new(Drawn(&self.drawn))]).into()
        };
        lume_ui::pace::paced(content, busy, move |_| step.clone())
    }

}

/// Notes when it is drawn on a layer at the card's size, not on the parked
/// 1 × 1 one that is still there while the resize goes through. 1 × 1: a
/// Stack drops a void (0 × 0) layer.
struct Drawn<'a>(&'a Cell<bool>);

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Drawn<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(1.0), Length::Fixed(1.0))
    }

    fn layout(&mut self, _: &mut Tree, _: &cosmic::Renderer, _: &layout::Limits) -> layout::Node {
        layout::Node::new(Size::new(1.0, 1.0))
    }

    fn draw(
        &self,
        _: &Tree,
        _: &mut cosmic::Renderer,
        _: &cosmic::Theme,
        _: &renderer::Style,
        _: Layout<'_>,
        _: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if viewport.width >= CARD_W {
            self.0.set(true);
        }
    }
}

/// Waits out the hold, then says so.
pub(super) fn hold<M: Send + 'static>(epoch: u64, done: fn(u64) -> M) -> Task<M> {
    cosmic::iced::Task::future(tokio::time::sleep(HOLD)).map(move |()| cosmic::Action::App(done(epoch)))
}

/// SF Symbols (SF Pro's private use area; sf-symbols-mapa.json).
pub(super) mod symbol {
    pub const SPEAKER_SLASH_FILL: char = '\u{1002A3}';
    pub const SPEAKER_WAVE_1_FILL: char = '\u{1002A5}';
    pub const SPEAKER_WAVE_2_FILL: char = '\u{1002A7}';
    pub const SPEAKER_WAVE_3_FILL: char = '\u{1002A9}';
    pub const SUN_MAX_FILL: char = '\u{1001AE}';
}

/// The speaker for a volume: silent when muted or at 0, then one, two or
/// three waves by thirds.
fn speaker(volume: f32, muted: bool) -> char {
    match volume {
        _ if muted || volume <= 0.0 => symbol::SPEAKER_SLASH_FILL,
        v if v < 1.0 / 3.0 => symbol::SPEAKER_WAVE_1_FILL,
        v if v < 2.0 / 3.0 => symbol::SPEAKER_WAVE_2_FILL,
        _ => symbol::SPEAKER_WAVE_3_FILL,
    }
}

/// The OSD's sober LumeOS HUD pill: `symbol` in a rounded icon well, progress bar
/// filled to `level` (0 to 1), and tabular percentage, faded to `opacity`.
pub(super) fn card<'a, M: 'static>(
    osd: &Osd,
    fallback_look: &Look,
    opacity: f32,
    symbol: char,
    level: f32,
    muted: bool,
) -> Element<'a, M> {
    if super::kit::nevoa() {
        return nevoa_card(osd, fallback_look, opacity, symbol, level, muted);
    }
    if let Some(g) = fallback_look.glass {
        return glass_card(osd, fallback_look, g, opacity, symbol, level, muted);
    }
    let look = super::kit::obsidian_popup_look(&osd.look.unwrap_or(*fallback_look), 1.0);
    let shell_bg = Color::from_rgb(0.020, 0.024, 0.035);
    let shell_edge = Color::from_rgba(1.0, 1.0, 1.0, 0.045);
    let shell_shadow = Color::from_rgba(0.0, 0.0, 0.0, 0.46);
    let well_bg = Color::from_rgb(0.082, 0.088, 0.105);
    let well_edge = Color::from_rgba(1.0, 1.0, 1.0, 0.075);
    let well_shadow = Shadow::default();
    let track = Color::from_rgba(1.0, 1.0, 1.0, 0.12);
    let fill = if muted { look.fg_subtle } else { look.accent };
    // The symbols live only in SF Pro: named, never the UI font's fallback.
    let font = cosmic::iced::Font { family: cosmic::iced::font::Family::Name("SF Pro Text"), ..Default::default() };
    let glyph = container(text(symbol.to_string()).size(SYMBOL_SIZE).font(font).class(cosmic::style::Text::Color(look.fg)))
        .width(ICO_WELL)
        .height(ICO_WELL)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(well_bg.into()),
            border: Border { radius: 8.0.into(), width: 1.0, color: well_edge },
            shadow: well_shadow,
            ..Default::default()
        })));
    let pct = (level.clamp(0.0, 1.0) * 100.0).round() as i32;
    let val_txt = if muted { "Mute".to_string() } else { format!("{pct}%") };
    let val = container(
        ui_text::mono(val_txt, TextStyle::Subheadline)
            .class(cosmic::style::Text::Color(look.fg_subtle)),
    )
    .width(VAL_W)
    .align_x(Alignment::End);
    let bar_w = (CARD_W - 2.0 * CARD_PAD_X - ICO_WELL - VAL_W - 2.0 * SYMBOL_GAP).max(60.0);
    let row = widget::row::with_children(vec![
        glyph.into(),
        bar(bar_w, level.clamp(0.0, 1.0), track, fill),
        val.into(),
    ])
    .spacing(SYMBOL_GAP)
    .align_y(Alignment::Center);
    let capsule = container(row)
        .width(CARD_W)
        .height(CARD_H)
        .padding(Padding { top: 0.0, bottom: 0.0, left: CARD_PAD_X, right: CARD_PAD_X })
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(shell_bg.into()),
            border: Border { radius: 18.0.into(), width: 0.5, color: shell_edge },
            shadow: Shadow { color: shell_shadow, offset: Vector::new(0.0, 8.0), blur_radius: 20.0 },
            ..Default::default()
        })));
    placed(osd, opacity, capsule)
}

/// The capsule where it shows, faded to `opacity` and on its way in or out.
fn placed<'a, M: 'static>(osd: &Osd, opacity: f32, capsule: impl Into<Element<'a, M>>) -> Element<'a, M> {
    let (dy, sc) = osd.motion_offset_scale(opacity);
    let capsule = widget::motion(capsule).opacity(opacity).scale(sc).offset(Vector::new(0.0, dy));
    let (side, _) = room();
    container(capsule)
        .padding(Padding { top: GAP, right: side, bottom: 0.0, left: side })
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .into()
}

/// The OSD on the popups' material (F70, the approved preview's `.osd`): a
/// capsule of the glass 42 tall, the symbol in a round well with its relief,
/// a 6 px track a little concave with its white fill, the value in 12
/// semibold. The look is the overlay's own (`tone::look_for`), at its tone.
fn glass_card<'a, M: 'static>(
    osd: &Osd,
    look: &Look,
    g: lume_ui::palette::PopupGlass,
    opacity: f32,
    symbol: char,
    level: f32,
    muted: bool,
) -> Element<'a, M> {
    const WELL: f32 = 26.0;
    const TRACK: f32 = 6.0;
    let font = cosmic::iced::Font { family: cosmic::iced::font::Family::Name("SF Pro Text"), ..Default::default() };
    let glyph = container(text(symbol.to_string()).size(SYMBOL_SIZE).font(font).class(cosmic::style::Text::Color(g.fg)))
        .width(WELL)
        .height(WELL)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);
    let glyph = lume_ui::relief::relief(glyph, g.disc, WELL / 2.0);
    let pct = (level.clamp(0.0, 1.0) * 100.0).round() as i32;
    let val_txt = if muted { "Mute".to_string() } else { format!("{pct}%") };
    let val = container(
        text(val_txt).size(lume_ui::text::px(12.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(g.fg)),
    )
    .width(VAL_W - 8.0)
    .align_x(Alignment::End);
    let (pad_l, pad_r, gap) = (8.0, 12.0, 10.0);
    let bar_w = (CARD_W - pad_l - pad_r - WELL - (VAL_W - 8.0) - 2.0 * gap).max(60.0);
    let level = level.clamp(0.0, 1.0);
    let mut rail = lume_ui::palette::Relief { fill: [g.track.fill[0], g.track.fill[1], g.track.fill[1]], ..g.track };
    rail.bottom = Color::TRANSPARENT;
    let track: Element<'a, M> = lume_ui::relief::relief(widget::Space::new().width(bar_w).height(TRACK), rail, TRACK / 2.0).into();
    let mut layers = vec![track];
    if level > 0.0 && !muted {
        let fill = lume_ui::relief::relief(widget::Space::new().width((bar_w * level).max(TRACK)).height(TRACK), g.fill, TRACK / 2.0);
        layers.push(fill.into());
    }
    let bar: Element<'a, M> = cosmic::iced::widget::stack(layers).width(bar_w).into();
    let row = widget::row::with_children(vec![glyph.into(), bar, val.into()]).spacing(gap).align_y(Alignment::Center);
    let content = container(row)
        .width(CARD_W)
        .height(CARD_H)
        .padding(Padding { top: 0.0, bottom: 0.0, left: pad_l, right: pad_r })
        .align_y(Alignment::Center);
    let capsule =
        lume_ui::frame::framed(content, g.card, CARD_H / 2.0, look.card.frame, g.contact[0]).and_shadow(g.contact[1]).lens(g.tone);
    placed(osd, opacity, capsule)
}

/// The SVG of the symbols of [`symbol`], as everywhere else in the bar.
fn icon_of(symbol: char) -> &'static str {
    match symbol {
        symbol::SPEAKER_WAVE_1_FILL => "speaker_1_fill",
        symbol::SPEAKER_WAVE_2_FILL => "speaker_2_fill",
        symbol::SPEAKER_WAVE_3_FILL => "speaker_3_fill",
        symbol::SUN_MAX_FILL => "sun_max_fill",
        _ => "speaker_slash_fill",
    }
}

const NEVOA_PAD_L: f32 = 8.0;
const NEVOA_GAP: f32 = 10.0;
const NEVOA_VAL_W: f32 = 34.0;
const NEVOA_TRACK: f32 = 5.0;
/// What the well, the value and the room between them leave.
const NEVOA_BAR_W: f32 = CARD_W - NEVOA_PAD_L - CARD_PAD_X - ICO_WELL - NEVOA_VAL_W - 2.0 * NEVOA_GAP;

/// The new look's (screens `sistema-volume` and `sistema-brilho`): the sheet
/// of every popup as a capsule, the symbol in a round veil, a thin track
/// filled in the ink and the value in figures of one width. Muted, nothing
/// is filled.
fn nevoa_card<'a, M: 'static>(osd: &Osd, look: &Look, opacity: f32, symbol: char, level: f32, muted: bool) -> Element<'a, M> {
    let pill = |w: f32, h: f32, color: Color| {
        container(widget::Space::new()).width(w).height(h).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(color.into()),
            border: Border { radius: (h / 2.0).into(), ..Default::default() },
            ..Default::default()
        })))
    };
    let (level, veil) = (level.clamp(0.0, 1.0), look.control.fill_2);
    let glyph = cosmic::iced::widget::stack([
        pill(ICO_WELL, ICO_WELL, veil).into(),
        container(super::kit::icon(icon_of(symbol), SYMBOL_SIZE, look.fg)).center(ICO_WELL).into(),
    ]);
    let mut rail = vec![pill(NEVOA_BAR_W, NEVOA_TRACK, veil).into()];
    if level > 0.0 && !muted {
        rail.push(pill(NEVOA_BAR_W * level, NEVOA_TRACK, look.fg).into());
    }
    let value = if muted { "Mute".to_string() } else { format!("{}%", (level * 100.0).round() as i32) };
    let value = ui_text::emphasized(value, TextStyle::Callout)
        .font(ui_text::tabular(TextStyle::Callout.font_emphasized()))
        .wrapping(cosmic::iced::widget::text::Wrapping::None)
        .class(cosmic::style::Text::Color(look.fg));
    let row = widget::row::with_children(vec![
        glyph.into(),
        cosmic::iced::widget::stack(rail).width(NEVOA_BAR_W).into(),
        container(value).width(NEVOA_VAL_W).align_x(Alignment::End).into(),
    ])
    .spacing(NEVOA_GAP)
    .align_y(Alignment::Center);
    let content = container(row)
        .width(CARD_W)
        .height(CARD_H)
        .padding(Padding { top: 0.0, bottom: 0.0, left: NEVOA_PAD_L, right: CARD_PAD_X })
        .align_y(Alignment::Center);
    placed(osd, opacity, super::kit::card_frame(CARD_W, CARD_H / 2.0, look, content.into()))
}

/// The bar (`w` wide): BAR_THICK, round ends, filled to `level`.
fn bar<'a, M: 'static>(w: f32, level: f32, track: Color, fill: Color) -> Element<'a, M> {
    let pill = |width: f32, color: Color| -> Element<'a, M> {
        container(widget::Space::new())
            .width(width)
            .height(BAR_THICK)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(color.into()),
                border: cosmic::iced::Border { radius: (BAR_THICK / 2.0).into(), ..Default::default() },
                ..Default::default()
            })))
            .into()
    };
    let mut rail = vec![pill(w, track)];
    if level > 0.0 {
        rail.push(pill((w * level).max(BAR_THICK), fill));
    }
    cosmic::iced::widget::stack(rail).width(w).into()
}

#[derive(Debug, Clone)]
pub enum Msg {
    Hide(u64),
    Settle(u64),
    Step,
}

/// The surfaces that already show the volume.
const SUPPRESS: &[&str] = &["cc", "sound"];

#[derive(Default)]
pub struct VolumeOsd {
    osd: Osd,
    /// The volume and mute last seen, and the output's name.
    last: Option<(f32, bool, String)>,
    /// When the default output first showed up (the SETTLE).
    since: Option<Instant>,
}

impl Overlay for VolumeOsd {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_volume_osd";
    const PIECE: Option<&'static str> = Some("osd-volume");
    const HIDE_UNDER: &'static [&'static str] = SUPPRESS;
    const SERVICES: &'static [&'static str] = &["audio"];

    fn view_affected_by(&self, changed: &'static str) -> bool {
        changed == "audio" && self.osd.is_shown()
    }

    fn draws_on(&self, output: &str) -> bool {
        self.osd.shown_on(output)
    }

    fn outputs(&self) -> Vec<String> {
        self.osd.outputs()
    }

    fn geometry(&self, screen: &Screen) -> Geometry {
        self.osd.geometry(screen)
    }

    fn input(&self, _: &str) -> Vec<Rectangle> {
        Vec::new()
    }

    fn blur_region(&self, output: &str, geometry: Geometry) -> Option<Vec<Rectangle>> {
        self.osd.blur_region(output, geometry)
    }

    fn on_services(&mut self, changed: &'static str, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        if changed == "settings" {
            self.osd.set_island_hud(cx.shared.config.island_huds);
            return Task::none();
        }
        if changed != "audio" {
            return Task::none();
        }
        let a = &cx.shared.sv.audio;
        if a.default.is_empty() {
            return Task::none();
        }
        let now = (a.volume, a.muted, a.default.clone());
        let since = *self.since.get_or_insert_with(Instant::now);
        let moved = self.last.as_ref().is_some_and(|(v, m, d)| {
            // A different output is not a change of volume (a headset
            // connecting), as the QML hears only volume and mute.
            *d == now.2 && ((v - now.0).abs() > 0.0001 || *m != now.1)
        });
        self.last = Some(now);
        // Followed even while the QML owns the piece, so a hand-over does
        // not read the next volume as a change.
        if !moved || since.elapsed() < SETTLE || !Self::PIECE.is_some_and(|p| cx.shared.sv.pieces.owns(p)) {
            return Task::none();
        }
        if SUPPRESS.iter().any(|s| cx.is_open(s)) {
            self.osd.drop_now();
            return Task::none();
        }
        match self.osd.show(cx.shared) {
            Some(epoch) => hold(epoch, Msg::Hide),
            None => Task::none(),
        }
    }

    fn update(&mut self, msg: Msg, _: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Hide(epoch) => return self.osd.hide(epoch, Msg::Settle),
            Msg::Settle(epoch) => self.osd.settle(epoch),
            Msg::Step => self.osd.frame(),
        }
        Task::none()
    }

    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Msg> {
        let busy = self.osd.animating();
        let Some(opacity) = self.osd.opacity(output) else { return widget::Space::new().into() };
        let a = &shared.sv.audio;
        let level = if a.muted { 0.0 } else { a.volume };
        self.osd.watch(card(&self.osd, &shared.look, opacity, speaker(a.volume, a.muted), level, a.muted), busy, Msg::Step)
    }

    fn take_absorbed(&mut self) -> bool {
        self.osd.take_absorbed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shown on "DP-1", as `show` leaves it.
    fn asked(at: Instant) -> Osd {
        let mut osd = Osd { output: Some("DP-1".into()), animations: true, ..Default::default() };
        osd.reveal = Some(osd.entrance());
        osd.waiting = Some(at);
        osd
    }

    #[test]
    fn the_entrance_waits_for_the_card_to_be_drawn() {
        let mut osd = asked(Instant::now());
        assert_eq!(osd.opacity("DP-1"), Some(0.004));
        assert!(osd.animating());
        // Frames with no drawing at its size: still waiting.
        osd.frame();
        assert!(osd.waiting.is_some());
        osd.drawn.set(true);
        osd.frame();
        assert!(osd.waiting.is_none());
        // Its clock starts now: at the very start of the fade.
        assert!(osd.opacity("DP-1").unwrap() < 0.2);
        assert!(osd.animating());
    }

    #[test]
    fn the_speaker_has_the_waves_of_its_third() {
        assert_eq!(speaker(0.8, true), symbol::SPEAKER_SLASH_FILL);
        assert_eq!(speaker(0.0, false), symbol::SPEAKER_SLASH_FILL);
        assert_eq!(speaker(0.1, false), symbol::SPEAKER_WAVE_1_FILL);
        assert_eq!(speaker(0.5, false), symbol::SPEAKER_WAVE_2_FILL);
        assert_eq!(speaker(1.2, false), symbol::SPEAKER_WAVE_3_FILL);
    }

    #[test]
    fn in_nevoa_the_track_has_what_the_drawing_gives_it() {
        assert_eq!(NEVOA_BAR_W, 192.0);
        for (level, name) in [(0.0, "speaker_slash_fill"), (0.18, "speaker_1_fill"), (0.48, "speaker_2_fill"), (0.72, "speaker_3_fill")] {
            assert_eq!(icon_of(speaker(level, false)), name);
            assert!(crate::symbols::bytes(name).is_some(), "{name}");
        }
        assert_eq!(icon_of(speaker(0.48, true)), "speaker_slash_fill");
        assert_eq!(icon_of(symbol::SUN_MAX_FILL), "sun_max_fill");
        assert!(crate::symbols::bytes("sun_max_fill").is_some());
    }

    #[test]
    fn the_layer_has_room_for_the_shadow_and_the_card_stays_put() {
        let (side, below) = room();
        let set = lume_ui::tokens::now();
        if set.nevoa() {
            assert!(side >= set.sheet.shadow_blur && below >= set.sheet.shadow_blur + set.sheet.shadow_y);
        } else {
            assert_eq!((side, below), (32.0, 36.0));
        }
        let mut osd = asked(Instant::now());
        let screen = Screen { name: "DP-1".into(), bar: true, ..Default::default() };
        assert_eq!(osd.geometry(&screen).size, ((CARD_W + 2.0 * side) as u32, (GAP + CARD_H + below) as u32));
        osd.set_island_hud(false);
        // 44 from the card to the screen's edge, in both looks.
        assert_eq!(osd.geometry(&screen).margin.1 as f32 + side, 44.0);
    }

    #[test]
    fn never_drawn_it_comes_in_anyway() {
        let mut osd = asked(Instant::now() - CLOCK_WAIT);
        osd.frame();
        assert!(osd.waiting.is_none());
    }

    #[test]
    fn hidden_before_it_was_drawn_it_leaves_from_nothing() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let _in = rt.enter();
        let mut osd = asked(Instant::now() - Duration::from_millis(300));
        osd.epoch = 1;
        let _ = osd.hide(1, |e| e);
        assert!(osd.waiting.is_none());
        assert!(osd.opacity("DP-1").unwrap() < 0.05);
        assert!(!osd.reveal.unwrap().opening());
    }
}
