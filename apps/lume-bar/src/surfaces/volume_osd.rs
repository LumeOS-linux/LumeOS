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
use cosmic::iced::{Alignment, Color, Length, Padding, Rectangle, Size, mouse};
use cosmic::widget::{self, container, text};
use lume_ui::anim::{self, Reveal};

use lume_ui::glass;

use super::{Geometry, Overlay, OverlayCx, Screen, Shared};
use crate::BAR_H;

/// The capsule.
const CARD_W: f32 = 220.0;
const CARD_H: f32 = 44.0;
/// Inside it: room at each end, the symbol's slot (fixed, so a speaker with
/// more waves does not push the bar), the gap, the bar's thickness.
const CARD_PAD: f32 = 14.0;
const SYMBOL_SLOT: f32 = 22.0;
const SYMBOL_SIZE: f32 = 16.0;
const SYMBOL_GAP: f32 = 10.0;
const BAR_THICK: f32 = 6.0;
/// Its gap from the screen's right end and under the bar (Theme.ccSideMargin,
/// ccTopMargin): where the Control Center opens.
const SIDE: f32 = 8.0;
const GAP: f32 = 8.0;
/// Room for the shadow: left of the card and under it.
const BLEED_LEFT: f32 = 32.0;
const BLEED_BELOW: f32 = 43.0;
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
    /// The capsule's look, read at the show (the material is read from
    /// settings.json: never on a frame).
    glass: Option<glass::Look>,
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
        // A card already in (or coming in) on that screen stays; one fading
        // out, or on another screen, comes in again.
        if moved || !self.reveal.is_some_and(|r| r.opening()) {
            self.animations = shared.animations;
            self.glass = Some(glass::Look::new(shared.look.dark, glass::Material::current()));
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

    fn shown_on(&self, output: &str) -> bool {
        self.output.as_deref() == Some(output) && self.reveal.is_some_and(|r| !r.done_closing())
    }

    /// Top-right, under the bar where there is one; the card and its shadow
    /// while shown, parked 1 × 1 otherwise.
    pub(super) fn geometry(&self, screen: &Screen) -> Geometry {
        let top = if screen.bar { BAR_H as i32 } else { 0 };
        if !self.shown_on(&screen.name) {
            return Geometry { anchor: Anchor::TOP | Anchor::RIGHT, margin: (top, 0, 0, 0), size: (1, 1) };
        }
        let w = (CARD_W + SIDE + BLEED_LEFT).ceil() as u32;
        let h = (GAP + CARD_H + BLEED_BELOW).ceil() as u32;
        Geometry { anchor: Anchor::TOP | Anchor::RIGHT, margin: (top, 0, 0, 0), size: (w, h) }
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

    /// The card with what tells when it was drawn at its size.
    pub(super) fn watch<'a, M: 'static>(&'a self, card: Element<'a, M>) -> Element<'a, M> {
        if self.waiting.is_none() {
            return card;
        }
        cosmic::iced::widget::stack([card, Element::new(Drawn(&self.drawn))]).into()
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

/// The OSD's capsule: `symbol` in its slot, then the bar filled to `level`
/// (0 to 1), faded to `opacity`.
pub(super) fn card<'a, M: 'static>(osd: &Osd, opacity: f32, symbol: char, level: f32) -> Element<'a, M> {
    let look = osd.glass.unwrap_or_else(|| glass::Look::new(true, glass::Material::Opaque));
    // The symbols live only in SF Pro: named, never the UI font's fallback.
    let font = cosmic::iced::Font { family: cosmic::iced::font::Family::Name("SF Pro Text"), ..Default::default() };
    let glyph = container(text(symbol.to_string()).size(SYMBOL_SIZE).font(font).class(cosmic::style::Text::Color(look.fg)))
        .width(SYMBOL_SLOT)
        .align_x(Alignment::Center);
    let bar_w = CARD_W - 2.0 * CARD_PAD - SYMBOL_SLOT - SYMBOL_GAP;
    let track = Color { a: if look.dark { 0.22 } else { 0.16 }, ..look.fg };
    let row = widget::row::with_children(vec![
        glyph.into(),
        widget::Space::new().width(SYMBOL_GAP).into(),
        bar(bar_w, level.clamp(0.0, 1.0), track, look.fg),
    ])
    .align_y(Alignment::Center);
    let capsule = glass::capsule(row, look).height(CARD_H).padding(CARD_PAD);
    let capsule = widget::motion(capsule).opacity(opacity);
    container(capsule)
        .padding(Padding { top: GAP, right: SIDE, bottom: 0.0, left: 0.0 })
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::End)
        .into()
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

    fn outputs(&self) -> Vec<String> {
        self.osd.outputs()
    }

    fn geometry(&self, screen: &Screen) -> Geometry {
        self.osd.geometry(screen)
    }

    fn input(&self, _: &str) -> Vec<Rectangle> {
        Vec::new()
    }

    fn on_services(&mut self, changed: &'static str, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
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
        }
        Task::none()
    }

    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Msg> {
        let Some(opacity) = self.osd.opacity(output) else { return widget::Space::new().into() };
        let a = &shared.sv.audio;
        let level = if a.muted { 0.0 } else { a.volume };
        self.osd.watch(card(&self.osd, opacity, speaker(a.volume, a.muted), level))
    }

    fn frame(&mut self) {
        self.osd.frame();
    }

    fn animating(&self) -> bool {
        self.osd.animating()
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
