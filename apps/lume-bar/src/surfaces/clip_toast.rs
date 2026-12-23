//! The clip toast (ClipToast.qml): a small pill at the bottom centre of the
//! focused monitor that says what just happened elsewhere. Pure feedback: no
//! input, no keyboard, never in the notification history, the newest event
//! replaces what is on screen. It shows:
//!
//! - a copy, and whether clipsync delivered it ("Sending…", "Sent to …",
//!   "Not sent · phone offline"), or a clip that came from another device;
//!   the kind and size, never the content (settings.json `clip_toast` off
//!   silences these, only these);
//! - the phone's screen mirroring starting, or why it could not;
//! - a noise mode picked on the Buds themselves;
//! - a media player going from playing to paused, or back;
//! - the focused window becoming a stack, or windows again.
//!
//! The first two come from files (`clip_events`), the next two from the buds
//! and media services, the last one from the compositor over the bar's socket
//! (`stack on`, `stack off`). An event of the same seq updates the card in
//! place.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::platform_specific::shell::commands::layer_surface::Anchor;
use cosmic::iced::{Alignment, Border, Color, Length, Padding, Rectangle, Shadow, Subscription, Vector};
use cosmic::widget::{self, container, image, text};
use lume_shell_core::clip_events::{self, Event};
use lume_shell_core::clipsync::size_text;
use lume_shell_core::media;
use lume_ui::anim::{self, ease};
use lume_ui::palette;

use super::bluetooth::{SPINNER_SPOKES, SPINNER_TICK, spinner_svg};
use super::kit::nevoa;
use super::volume_osd::focused;
use super::{Geometry, Overlay, OverlayCx, Screen, Shared, kit};
use crate::Look;

/// Minimalist LumeOS feedback pill geometry: sleek, compact, centered under the Dynamic Island.
/// The widest it gets, with the texts at their own size: see [`widest`].
const MAX_W: f32 = 286.0;
const MIN_W: f32 = 148.0;
const CARD_H: f32 = 36.0;
const TOP_GAP: f32 = 6.0;
const TRAVEL: f32 = 6.0;
/// Room for the shadow beside and below the card.
const BLEED: f32 = 32.0;
const BLEED_BELOW: f32 = 36.0;
const PAD_LEFT: f32 = 9.0;
/// The pill's corners: half its height.
const PILL_RADIUS: f32 = 18.0;
const PAD_RIGHT: f32 = 13.0;
const ICON: f32 = 20.0;
const SPACING: f32 = 8.0;
/// What of its width is no text.
const NO_TEXT_W: f32 = PAD_LEFT + PAD_RIGHT + ICON + SPACING;

/// The widest the card gets with the texts at `scale` (larger, it grows with
/// them, so that what fits still does), on a screen `screen` wide.
fn widest(scale: f32, screen: f32) -> f32 {
    (MAX_W * scale.max(1.0)).round().min(screen - 2.0 * BLEED).max(MIN_W)
}
/// A thumbnail's side, px: 32 at up to 3x.
const THUMB: u32 = 96;
/// How long what went wrong stays, ms: only the toast says why.
const FAULT_HOLD: u64 = 5000;
/// How long a player's new state must hold to count (Chromium flips twice).
const MEDIA_HOLD: Duration = Duration::from_millis(150);

#[derive(Debug, Clone)]
pub enum Msg {
    Event(Event),
    /// A player's state held since the change numbered here.
    MediaHeld(String, u64),
    Thumb(Key, image::Handle),
    /// Windows were put on a stack, or taken off it.
    Stacked(bool),
    Hide(u64),
    Settle(u64),
    Spin,
    Step,
}

/// What is on the card: an event of a file (its source and seq) or one of
/// ours. The same key again updates the card in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    File(usize, i64),
    Own(u64),
}

#[derive(Debug, Clone)]
enum Content {
    File(Event),
    Noise(i32),
    Media { playing: bool, title: String, artist: String },
    Stack { on: bool },
}

/// What the card says, and for how long.
#[derive(Debug, PartialEq)]
struct Card {
    glyph: &'static str,
    heading: &'static str,
    /// After the heading, dimmer ("Text · 12 chars").
    detail: String,
    /// The second line.
    line: String,
    /// The line is about a phone or another device.
    device: bool,
    ok: bool,
    busy: bool,
    failed: bool,
    hold: u64,
}

impl Card {
    /// The one text after the heading: how it is going or what went wrong,
    /// where there is any of that, before what was copied.
    fn secondary(&self) -> &str {
        if self.failed || self.busy || self.device || self.detail.is_empty() { &self.line } else { &self.detail }
    }
}

fn or(a: &str, b: &str, c: &str) -> String {
    [a, b, c].into_iter().find(|s| !s.is_empty()).unwrap_or_default().to_string()
}

impl Content {
    fn card(&self) -> Card {
        let mut card = Card {
            glyph: "doc_on_doc",
            heading: "Copied",
            detail: String::new(),
            line: String::new(),
            device: false,
            ok: false,
            busy: false,
            failed: false,
            hold: 1000,
        };
        match self {
            Content::Noise(mode) => {
                // The Buds island's names and glyphs; adaptive is only ever
                // set on the buds.
                (card.heading, card.glyph) = match mode {
                    0 => ("Off", "nosign"),
                    1 => ("Noise Reduction", "noise_control_on"),
                    2 => ("Ambient", "hearing"),
                    3 => ("Adaptive", "auto_mode"),
                    _ => ("Noise Control", "noise_control_on"),
                };
                card.line = "Buds 3 Pro".into();
                card.hold = 900;
            }
            Content::Media { playing, title, artist } => {
                (card.heading, card.glyph) = if *playing { ("Playing", "play_fill") } else { ("Paused", "pause_fill") };
                card.line = [title.as_str(), artist].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" — ");
                card.hold = 900;
            }
            Content::Stack { on } => {
                (card.heading, card.glyph) =
                    if *on { ("Stacked", "rectangle_fill_on_rectangle_fill") } else { ("Unstacked", "rectangle_on_rectangle") };
                card.hold = 900;
            }
            Content::File(e) if e.kind == "mirror" => {
                let phone = or(&e.name, "phone", "");
                card.heading = "Screen Mirroring";
                card.glyph = "screen_share";
                match e.state.as_str() {
                    "connecting" => {
                        card.line = format!("Connecting to {phone}…");
                        card.busy = true;
                        // Until its verdict, which can take 15 s.
                        card.hold = 30_000;
                    }
                    "started" => {
                        card.line = phone;
                        card.ok = true;
                    }
                    "failed" => {
                        // The reason alone: beside the heading there is room for some 130 px.
                        card.line = match e.reason.as_str() {
                            "unreachable" => "Phone out of reach",
                            "no-adb" => "Wireless debugging off",
                            "scrcpy" => "Couldn't start",
                            _ => "Couldn't connect",
                        }
                        .into();
                        card.failed = true;
                        card.hold = FAULT_HOLD;
                    }
                    _ => {}
                }
            }
            Content::File(e) => {
                card.detail = if e.preview.starts_with("••") {
                    // clipsync masks a password's preview, and its QR code's.
                    "Password".into()
                } else if e.kind == "image" {
                    format!("Image · {}", size_text(e.size))
                } else {
                    format!("Text · {} {}", e.size, if e.size == 1 { "char" } else { "chars" })
                };
                let from = || or(&e.from_name, &e.from, "another device");
                match (e.dir.as_str(), e.state.as_str()) {
                    ("in", "incoming") => {
                        card.heading = "Receiving";
                        card.line = format!("Receiving from {}…", from());
                        card.device = true;
                        card.busy = true;
                        card.hold = 15_000;
                    }
                    ("in", "refused") => {
                        card.heading = "Not received";
                        card.detail.clear();
                        card.line = match e.reason.as_str() {
                            "too-big" => "Too big",
                            "unsupported" => "Not supported",
                            _ => "Couldn't copy it",
                        }
                        .into();
                        card.hold = FAULT_HOLD;
                    }
                    ("in", _) => {
                        card.line = format!("From {}", from());
                        card.device = true;
                    }
                    (_, "copied") => {
                        card.line = "Sending…".into();
                        card.busy = true;
                        // Until the verdict: an offline hub answers in 3 s.
                        card.hold = 3500;
                    }
                    (_, "sent") => {
                        card.line = if e.to_names.is_empty() { "Sent".into() } else { format!("Sent to {}", e.to_names.join(", ")) };
                        card.device = true;
                        card.ok = true;
                    }
                    // A password: why it is not on the phone, or it looks like a fault.
                    (_, "local") if e.reason == "sensitive" => {
                        card.heading = "Not sent";
                        card.detail = "Password stays on this PC".into();
                        card.hold = 2500;
                    }
                    (_, "local") => {
                        card.line = match e.reason.as_str() {
                            "offline" => "Not sent · phone offline",
                            "no-peers" => "Not sent · no device",
                            "too-big" => "Not sent · too big",
                            "unsupported" => "Not sent · not supported",
                            _ => "Not sent",
                        }
                        .into();
                        // With no reason there was no device to send to: only a copy.
                        card.failed = !e.reason.is_empty();
                        if card.failed {
                            card.hold = FAULT_HOLD;
                        }
                    }
                    _ => {}
                }
            }
        }
        card
    }
}

/// The card's fade and rise: in, OutQuint over the base time, coming up from
/// below; out, a plain InQuad fade where it is.
#[derive(Debug, Clone, Copy)]
struct Motion {
    start: Instant,
    from: f32,
    opening: bool,
    rises: bool,
    ms: u64,
}

impl Motion {
    fn progress_at(&self, now: Instant) -> f32 {
        if self.ms == 0 {
            1.0
        } else {
            (now.saturating_duration_since(self.start).as_secs_f32() * 1000.0 / self.ms as f32).min(1.0)
        }
    }

    fn progress(&self) -> f32 {
        self.progress_at(Instant::now())
    }

    fn opacity_at(&self, now: Instant) -> f32 {
        let t = self.progress_at(now);
        if self.opening { self.from + (1.0 - self.from) * ease::out_quint(t) } else { self.from * (1.0 - ease::in_quad(t)) }
    }

    fn opacity(&self) -> f32 {
        self.opacity_at(Instant::now())
    }

    /// Vertical offset: drops down from behind the Dynamic Island on open,
    /// and pulls straight UP into the Dynamic Island when absorbed on close!
    fn drop_at(&self, now: Instant) -> f32 {
        let t = self.progress_at(now);
        if self.opening {
            if self.rises { -18.0 * (1.0 - ease::out_quint(t)) } else { 0.0 }
        } else {
            -36.0 * ease::in_quad(t)
        }
    }

    fn scale_at(&self, now: Instant) -> f32 {
        let t = self.progress_at(now);
        if self.opening {
            if self.rises { 0.80 + 0.20 * ease::out_quint(t) } else { 1.0 }
        } else {
            1.0 - 0.46 * ease::in_quad(t)
        }
    }

    fn running_at(&self, now: Instant) -> bool {
        self.progress_at(now) < 1.0
    }

    fn running(&self) -> bool {
        self.running_at(Instant::now())
    }
}

/// A player as last announced (or first seen), and the change waiting.
#[derive(Debug, Clone, Copy)]
struct Watched {
    settled: Playback,
    seen: Playback,
    epoch: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Playback {
    Playing,
    Paused,
    Stopped,
}

impl From<&media::Player> for Playback {
    fn from(p: &media::Player) -> Self {
        match (p.playing, p.stopped) {
            (true, _) => Playback::Playing,
            (_, true) => Playback::Stopped,
            _ => Playback::Paused,
        }
    }
}

#[derive(Default)]
pub struct ClipToast {
    shown: Option<(Key, Content)>,
    thumb: Option<(Key, image::Handle)>,
    motion: Option<Motion>,
    /// The screen it shows on now (or showed on last).
    output: Option<String>,
    /// Every screen it showed on: the layer stays made there, parked.
    warm: Vec<String>,
    /// Bumped by every event: a hold only hides the card if none came since.
    epoch: u64,
    own: u64,
    spin: u8,
    animations: bool,
    bottom_hud: bool,
    absorb_pending: bool,
    /// The buds' last count of modes picked on them.
    picks: Option<u32>,
    players: HashMap<String, Watched>,
    media_epoch: u64,
}

impl ClipToast {
    fn opacity(&self) -> f32 {
        self.motion.map_or(0.0, |m| m.opacity())
    }

    fn visible(&self) -> bool {
        self.shown.is_some() && self.motion.is_some_and(|m| m.opening || m.running())
    }

    /// "preview" is `lume-bar --preview`'s one screen.
    fn shown_on(&self, output: &str) -> bool {
        self.visible() && (output == "preview" || self.output.as_deref() == Some(output))
    }

    fn busy(&self) -> bool {
        self.visible() && self.shown.as_ref().is_some_and(|(_, c)| c.card().busy)
    }

    /// Puts `content` on the card and restarts its time.
    fn present(&mut self, key: Key, content: Content, shared: &Shared) -> Task<Msg> {
        self.animations = shared.animations;
        self.bottom_hud = !shared.config.island_huds;
        if self.shown.as_ref().is_none_or(|(k, _)| *k != key) {
            // News goes to the monitor with the focus; an update stays put.
            let screen = focused(shared);
            if self.output != screen {
                self.motion = None;
            }
            if let Some(s) = &screen
                && !self.warm.contains(s)
            {
                self.warm.push(s.clone());
            }
            self.output = screen;
            self.thumb = None;
        }
        let hold = content.card().hold;
        self.shown = Some((key, content));
        // Coming in, or in: it stays. Mostly gone: the entrance again.
        let opacity = self.opacity();
        if opacity < 0.5 && !self.motion.is_some_and(|m| m.opening) {
            let ms = anim::open_ms(anim::BASE, self.animations);
            self.motion = Some(Motion { start: Instant::now(), from: opacity, opening: true, rises: self.animations, ms });
        } else if let Some(m) = self.motion.as_mut().filter(|m| !m.opening) {
            let ms = anim::open_ms(anim::BASE, self.animations);
            *m = Motion { start: Instant::now(), from: opacity, opening: true, rises: false, ms };
        }
        self.epoch += 1;
        let epoch = self.epoch;
        cosmic::task::future(async move {
            tokio::time::sleep(Duration::from_millis(hold)).await;
            Msg::Hide(epoch)
        })
    }

    fn on_event(&mut self, e: Event, shared: &Shared) -> Task<Msg> {
        if e.is_clip() && !clip_toast_on() {
            return Task::none();
        }
        let key = Key::File(e.source, e.seq);
        let path = (e.kind == "image" && !e.image.is_empty()).then(|| e.image.clone());
        let task = self.present(key, Content::File(e), shared);
        // The path can come with a later state ("received" after "incoming").
        match path {
            Some(path) if self.thumb.is_none() => Task::batch([task, thumb(key, async move { Some(path.into()) })]),
            _ => task,
        }
    }

    fn own_key(&mut self) -> Key {
        self.own += 1;
        Key::Own(self.own)
    }

    /// Each player's state against the last one that held. A player that
    /// appears or leaves says nothing.
    fn on_media(&mut self, players: &[media::Player]) -> Task<Msg> {
        self.players.retain(|bus, _| players.iter().any(|p| p.bus == *bus));
        let mut tasks = Vec::new();
        for p in players {
            let now = Playback::from(p);
            let w = self.players.entry(p.bus.clone()).or_insert(Watched { settled: now, seen: now, epoch: 0 });
            if w.seen == now {
                continue;
            }
            self.media_epoch += 1;
            (w.seen, w.epoch) = (now, self.media_epoch);
            let held = Msg::MediaHeld(p.bus.clone(), w.epoch);
            tasks.push(cosmic::task::future(async move {
                tokio::time::sleep(MEDIA_HOLD).await;
                held
            }));
        }
        Task::batch(tasks)
    }

    /// `bus` kept its state for long enough: what it went from and to, when
    /// that is worth a card. A stop is only the new baseline.
    fn media_held(&mut self, bus: &str, epoch: u64) -> Option<bool> {
        let w = self.players.get_mut(bus).filter(|w| w.epoch == epoch)?;
        let was = std::mem::replace(&mut w.settled, w.seen);
        match (was, w.seen) {
            (Playback::Playing, Playback::Paused) => Some(false),
            (Playback::Paused, Playback::Playing) => Some(true),
            _ => None,
        }
    }
}

/// settings.json `clip_toast`, default on.
fn clip_toast_on() -> bool {
    crate::settings::flag("clip_toast", true)
}

/// Decodes a picture to a small square off the UI thread: the clip may be a
/// whole 4K screenshot.
fn thumb(key: Key, path: impl Future<Output = Option<std::path::PathBuf>> + Send + 'static) -> Task<Msg> {
    cosmic::iced::Task::future(async move {
        let path = path.await?;
        tokio::task::spawn_blocking(move || {
            let img = cosmic::iced::advanced::graphics::image::load(&image::Handle::from_path(&path)).ok()?;
            let (w, h) = img.dimensions();
            Some(image::Handle::from_rgba(THUMB, THUMB, cover(img.as_raw(), w, h, THUMB)?))
        })
        .await
        .ok()?
    })
    .and_then(move |handle| Task::done(cosmic::Action::App(Msg::Thumb(key, handle))))
}

/// The middle square of an RGBA picture, averaged down (or repeated up) to
/// `side` × `side`.
pub(super) fn cover(src: &[u8], w: u32, h: u32, side: u32) -> Option<Vec<u8>> {
    let cut = w.min(h);
    if cut == 0 || side == 0 || src.len() != w as usize * h as usize * 4 {
        return None;
    }
    let (x0, y0) = ((w - cut) / 2, (h - cut) / 2);
    // Source pixels of output pixel `i`: at least one.
    let span = |i: u32| {
        let at = |i: u32| (u64::from(i) * u64::from(cut) / u64::from(side)) as u32;
        let a = at(i);
        a..at(i + 1).max(a + 1)
    };
    let mut out = Vec::with_capacity((side * side * 4) as usize);
    for oy in 0..side {
        for ox in 0..side {
            let (mut sum, mut n) = ([0u64; 4], 0u64);
            for y in span(oy) {
                for x in span(ox) {
                    let at = ((y0 + y) as usize * w as usize + (x0 + x) as usize) * 4;
                    let a = u64::from(src[at + 3]);
                    for c in 0..3 {
                        sum[c] += u64::from(src[at + c]) * a;
                    }
                    sum[3] += a;
                    n += 1;
                }
            }
            let a = sum[3].max(1);
            out.extend([(sum[0] / a) as u8, (sum[1] / a) as u8, (sum[2] / a) as u8, (sum[3] / n) as u8]);
        }
    }
    Some(out)
}

fn spin_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        loop {
            tokio::time::sleep(SPINNER_TICK).await;
            if out.send(Msg::Spin).await.is_err() {
                return;
            }
        }
    })
}

fn event_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    use cosmic::iced::futures::StreamExt;
    clip_events::watch().map(Msg::Event)
}

impl Overlay for ClipToast {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_clip_toast";
    const SERVICES: &'static [&'static str] = &["media", "buds"];

    fn view_affected_by(&self, changed: &'static str) -> bool {
        Self::SERVICES.contains(&changed) && self.motion.is_some()
    }

    fn draws_on(&self, output: &str) -> bool {
        self.shown_on(output)
    }

    fn outputs(&self) -> Vec<String> {
        self.warm.clone()
    }

    /// Top centre directly under the Dynamic Island; the widest card and its shadow
    /// while shown, parked 1 × 1 otherwise. Layer starts strictly at `BAR_H` so it
    /// never overlaps `lume_bar` or triggers Hyprland blur flicker.
    fn geometry(&self, screen: &Screen) -> Geometry {
        let top = if screen.bar { crate::BAR_H as i32 } else { 0 };
        let w = widest(lume_ui::text::scale(), screen.width) + 2.0 * BLEED;
        let h = TOP_GAP + CARD_H + TRAVEL + BLEED_BELOW;
        if !self.shown_on(&screen.name) {
            return Geometry { anchor: Anchor::TOP | Anchor::LEFT, margin: (top, 0, 0, 0), size: (1, 1) };
        }
        if !self.bottom_hud {
            // Anchor::TOP centers dead-center under the Dynamic Island at any scale!
            Geometry { anchor: Anchor::TOP, margin: (top, 0, 0, 0), size: (w as u32, h as u32) }
        } else {
            Geometry { anchor: Anchor::BOTTOM, margin: (0, 0, 14, 0), size: (w as u32, h as u32) }
        }
    }

    fn input(&self, _: &str) -> Vec<Rectangle> {
        Vec::new()
    }

    fn blur_region(&self, _output: &str, _geometry: Geometry) -> Option<Vec<Rectangle>> {
        None
    }

    fn on_services(&mut self, changed: &'static str, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        match changed {
            "settings" => {
                self.bottom_hud = !cx.shared.config.island_huds;
                Task::none()
            }
            "media" => self.on_media(&cx.shared.media.players),
            "buds" => {
                let buds = &cx.shared.sv.buds;
                let before = self.picks.replace(buds.noise_picks);
                if before.is_none_or(|n| n == buds.noise_picks) || buds.noise_mode < 0 {
                    return Task::none();
                }
                let key = self.own_key();
                self.present(key, Content::Noise(buds.noise_mode), cx.shared)
            }
            _ => Task::none(),
        }
    }

    fn update(&mut self, msg: Msg, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Event(e) => return self.on_event(e, cx.shared),
            Msg::MediaHeld(bus, epoch) => {
                let Some(playing) = self.media_held(&bus, epoch) else { return Task::none() };
                let Some(p) = cx.shared.media.players.iter().find(|p| p.bus == bus) else { return Task::none() };
                let key = self.own_key();
                let art = p.art_url.clone();
                let content = Content::Media { playing, title: or(&p.title, &p.identity, ""), artist: p.artist.clone() };
                let task = self.present(key, content, cx.shared);
                if art.is_empty() {
                    return task;
                }
                return Task::batch([task, thumb(key, async move { media::art_file(&art).await })]);
            }
            Msg::Stacked(on) => {
                let key = self.own_key();
                return self.present(key, Content::Stack { on }, cx.shared);
            }
            Msg::Thumb(key, handle) => {
                if self.shown.as_ref().is_some_and(|(k, _)| *k == key) {
                    self.thumb = Some((key, handle));
                }
            }
            Msg::Hide(epoch) if epoch == self.epoch => {
                let ms = anim::exit_ms(220, self.animations);
                self.motion = Some(Motion { start: Instant::now(), from: self.opacity(), opening: false, rises: false, ms });
                if !self.bottom_hud && self.animations {
                    self.absorb_pending = true;
                }
                return cosmic::task::future(async move {
                    tokio::time::sleep(anim::ms(ms + 20)).await;
                    Msg::Settle(epoch)
                });
            }
            // Gone: the sync after this parks the layer. The key stays, so a
            // verdict later than the hold still finds its card.
            Msg::Settle(epoch) if epoch == self.epoch => self.motion = None,
            Msg::Hide(_) | Msg::Settle(_) | Msg::Step => {}
            Msg::Spin => self.spin = (self.spin + 1) % SPINNER_SPOKES,
        }
        Task::none()
    }

    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Msg> {
        let (Some((_, content)), Some(motion), true) = (&self.shown, self.motion, self.shown_on(output)) else {
            return widget::Space::new().into();
        };
        let now = Instant::now();
        let busy = motion.running_at(now);
        // On the popups' material (F70) the toast is of its glass, at its
        // tone; off it, the island's obsidian, or in the new look a sheet.
        let look = if nevoa() || shared.look.glass.is_some() { shared.look } else { kit::obsidian_popup_look(&shared.look, 1.0) };
        let card = pill(&look, content.card(), self.thumb.as_ref().map(|(_, h)| h), self.spin);
        let card = widget::motion(card)
            .opacity(motion.opacity_at(now))
            .scale(motion.scale_at(now))
            .offset(Vector::new(0.0, motion.drop_at(now)));
        let body = container(card)
            .padding(Padding { top: TOP_GAP, left: BLEED, right: BLEED, bottom: 0.0 })
            // The layer is as wide as `geometry` says.
            .width(Length::Fill)
            .height(TOP_GAP + CARD_H + TRAVEL + BLEED_BELOW)
            .align_x(Alignment::Center);
        lume_ui::pace::paced(body, busy, |_| Msg::Step)
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        match (verb, arg) {
            ("stack", "on") => Some(Msg::Stacked(true)),
            ("stack", "off") => Some(Msg::Stacked(false)),
            _ => None,
        }
    }

    fn take_absorbed(&mut self) -> bool {
        if self.absorb_pending && self.motion.is_some_and(|m| !m.opening && m.progress() >= 0.45) {
            self.absorb_pending = false;
            true
        } else {
            false
        }
    }

    fn subscription(&self) -> Subscription<Msg> {
        let events = Subscription::run(event_stream);
        if self.busy() { Subscription::batch([events, Subscription::run(spin_stream)]) } else { events }
    }
}

fn line<'a>(s: String, size: f32, color: Color) -> widget::Text<'a, cosmic::Theme, cosmic::Renderer> {
    text(s)
        .size(lume_ui::text::px(size))
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(color))
}

fn pill<'a>(look: &Look, card: Card, thumb: Option<&image::Handle>, spin: u8) -> Element<'a, Msg> {
    let subtle = look.fg_subtle;
    let on_accent = if nevoa() { look.control.on_accent } else { look.fg_on_accent };
    let icon: Element<'a, Msg> = match thumb {
        Some(handle) => {
            let (edge, radius) = if nevoa() {
                (look.control.line, lume_ui::tokens::now().control.radius_tiny)
            } else {
                (palette::over(look.card.bg, look.accent, if look.dark { 0.40 } else { 0.30 }), 6.0)
            };
            let picture = widget::image(handle.clone()).width(ICON).height(ICON).border_radius([radius; 4]);
            let frame = container(widget::Space::new()).width(ICON).height(ICON).class(cosmic::style::Container::Custom(
                Box::new(move |_| container::Style {
                    border: Border { radius: radius.into(), width: 1.0, color: edge },
                    ..Default::default()
                }),
            ));
            cosmic::iced::widget::stack(vec![picture.into(), frame.into()]).into()
        }
        None if look.glass.is_some() && !nevoa() => {
            let glyph = container(kit::icon(card.glyph, 11.0, look.fg_on_accent)).center_x(20).center_y(20);
            container(kit::disc(look, 10.0, Some(look.accent), glyph)).center_x(ICON).center_y(ICON).into()
        }
        None => {
            let accent = look.accent;
            let disc = container(kit::icon(card.glyph, 11.0, on_accent)).center_x(20).center_y(20).class(
                cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(accent.into()),
                    border: Border { radius: 10.0.into(), ..Default::default() },
                    ..Default::default()
                })),
            );
            container(disc).center_x(ICON).center_y(ICON).into()
        }
    };

    let text_w = widest(lume_ui::text::scale(), f32::INFINITY) - NO_TEXT_W;
    // Minimalist single-line toast: crisp heading + concise status/detail.
    let mut parts: Vec<Element<'a, Msg>> = vec![
        text(card.heading)
            .size(lume_ui::text::px(12.0))
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(look.fg))
            .into(),
    ];
    if card.busy {
        parts.push(spinner_svg(10.0, subtle, spin));
    }
    let secondary = card.secondary().to_string();
    if !secondary.is_empty() {
        parts.push(
            container(line(secondary, 11.5, if card.failed { look.danger } else { subtle }))
                .max_width((text_w - 64.0).max(60.0))
                .into(),
        );
    }
    if card.ok {
        parts.push(kit::icon("checkmark_alt", 11.0, kit::check_ink(look, false)));
    }
    let lines = widget::row::with_children(parts).spacing(6).align_y(Alignment::Center);

    let row = widget::row::with_children(vec![icon, container(lines).max_width(text_w).into()])
        .spacing(SPACING)
        .align_y(Alignment::Center);
    // As wide as its text, never under MIN_W.
    let strip = || widget::Space::new().width(MIN_W).height(1.0).into();
    let body = widget::column::with_children(vec![
        strip(),
        container(row)
            .padding(Padding { left: PAD_LEFT, right: PAD_RIGHT, ..Padding::ZERO })
            .height(Length::Fill)
            .align_y(Alignment::Center)
            .into(),
        strip(),
    ])
    .height(CARD_H);
    if nevoa() || look.glass.is_some() {
        return kit::card_frame(Length::Shrink, PILL_RADIUS, look, body.into());
    }
    let shell_bg = Color::from_rgb(0.020, 0.024, 0.035);
    let shell_edge = Color::from_rgba(1.0, 1.0, 1.0, 0.045);
    let shell_shadow = Color::from_rgba(0.0, 0.0, 0.0, 0.46);
    container(body)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(shell_bg.into()),
            border: Border { radius: PILL_RADIUS.into(), width: 0.5, color: shell_edge },
            shadow: Shadow { color: shell_shadow, offset: Vector::new(0.0, 8.0), blur_radius: 20.0 },
            ..Default::default()
        })))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(dir: &str, kind: &str, state: &str) -> Event {
        Event { dir: dir.into(), kind: kind.into(), state: state.into(), size: 1, ..Default::default() }
    }

    fn says(e: Event) -> (&'static str, String, String) {
        let c = Content::File(e).card();
        (c.heading, c.detail, c.line)
    }

    #[test]
    fn a_copy_says_where_it_went() {
        let s = |a: &'static str, b: &str, c: &str| (a, b.to_string(), c.to_string());
        assert_eq!(says(clip("out", "text", "copied")), s("Copied", "Text · 1 char", "Sending…"));
        let sent = Event { to_names: vec!["Tablet".into(), "Phone".into()], ..clip("out", "image", "sent") };
        assert_eq!(says(sent), s("Copied", "Image · 1 B", "Sent to Tablet, Phone"));
        let off = Event { reason: "offline".into(), preview: "••••".into(), ..clip("out", "text", "local") };
        assert_eq!(says(off), s("Copied", "Password", "Not sent · phone offline"));
        let come = Event { from: "phone".into(), ..clip("in", "image", "incoming") };
        assert_eq!(says(come.clone()), s("Receiving", "Image · 1 B", "Receiving from phone…"));
        let here = Event { from_name: "Phone".into(), state: "received".into(), ..come };
        assert_eq!(says(here), s("Copied", "Image · 1 B", "From Phone"));
    }

    /// The pill has room for one text: a copy that did not get there says so.
    #[test]
    fn the_part_that_shows_is_what_became_of_the_copy() {
        let shows = |e: Event| Content::File(e).card().secondary().to_string();
        assert_eq!(shows(clip("out", "text", "copied")), "Sending…");
        for (reason, says) in [
            ("offline", "Not sent · phone offline"),
            ("no-peers", "Not sent · no device"),
            ("too-big", "Not sent · too big"),
            ("unsupported", "Not sent · not supported"),
        ] {
            let e = Event { reason: reason.into(), ..clip("out", "text", "local") };
            let card = Content::File(e.clone()).card();
            assert!(card.failed && !card.busy);
            assert_eq!(shows(e), says);
        }
        // No device connected is the everyday copy, not a fault.
        assert_eq!(shows(clip("out", "text", "local")), "Text · 1 char");
        // A password is not a fault: as before.
        let kept = Content::File(Event { reason: "sensitive".into(), ..clip("out", "text", "local") }).card();
        assert!(!kept.failed);
        assert_eq!((kept.heading, kept.secondary()), ("Not sent", "Password stays on this PC"));
        assert_eq!(shows(Event { reason: "too-big".into(), ..clip("in", "image", "refused") }), "Too big");
        assert_eq!(Content::Noise(1).card().secondary(), "Buds 3 Pro");
    }

    /// Text of 13 and less, the width it had; of 15, as much wider; never past the screen.
    #[test]
    fn it_grows_with_the_text_and_not_past_the_screen() {
        assert_eq!(widest(1.0, 1920.0), MAX_W);
        assert_eq!(widest(0.9, 1920.0), MAX_W);
        assert_eq!(widest(15.0 / 13.0, 1920.0), 330.0);
        assert_eq!(widest(3.0, 600.0), 600.0 - 2.0 * BLEED);
        // What is no text keeps its size: there is more than the same room.
        assert!((widest(15.0 / 13.0, 1920.0) - NO_TEXT_W) / (MAX_W - NO_TEXT_W) > 15.0 / 13.0);
    }

    #[test]
    fn a_mirror_that_failed_says_why_in_red() {
        for (reason, says) in [
            ("unreachable", "Phone out of reach"),
            ("no-adb", "Wireless debugging off"),
            ("scrcpy", "Couldn't start"),
            ("", "Couldn't connect"),
        ] {
            let card = Content::File(Event { reason: reason.into(), ..clip("", "mirror", "failed") }).card();
            assert!(card.failed);
            assert_eq!((card.heading, card.secondary()), ("Screen Mirroring", says));
        }
    }

    /// Not its text nor its size, and that it was not sent, on the part that shows.
    #[test]
    fn a_password_that_stays_says_so() {
        for kind in ["text", "image"] {
            let e = Event { reason: "sensitive".into(), preview: "••••".into(), size: 0, ..clip("out", kind, "local") };
            assert_eq!(says(e), ("Not sent", "Password stays on this PC".into(), String::new()));
        }
        let e = Event { reason: "too-big".into(), size: 0, ..clip("in", "image", "refused") };
        assert_eq!(says(e), ("Not received", String::new(), "Too big".into()));
    }

    #[test]
    fn waiting_states_hold_for_their_verdict() {
        let hold = |kind: &str, state: &str, dir: &str| Content::File(clip(dir, kind, state)).card().hold;
        assert_eq!(hold("text", "copied", "out"), 3500);
        assert_eq!(hold("image", "incoming", "in"), 15_000);
        assert_eq!(hold("mirror", "connecting", ""), 30_000);
        assert_eq!(hold("mirror", "started", ""), 1000);
    }

    /// Whatever went wrong stays five seconds, and nothing else changes with it.
    #[test]
    fn a_fault_stays_long_enough_to_be_read() {
        let hold = |dir: &str, kind: &str, state: &str, reason: &str| {
            Content::File(Event { reason: reason.into(), ..clip(dir, kind, state) }).card().hold
        };
        for reason in ["offline", "no-peers", "too-big", "unsupported", "other"] {
            assert_eq!(hold("out", "text", "local", reason), 5000, "{reason}");
        }
        for reason in ["too-big", "unsupported", ""] {
            assert_eq!(hold("in", "image", "refused", reason), 5000, "{reason}");
        }
        for reason in ["unreachable", "no-adb", "scrcpy", ""] {
            assert_eq!(hold("", "mirror", "failed", reason), 5000, "{reason}");
        }
        // Only a copy, one that went, and a password, which is no fault.
        assert_eq!(hold("out", "text", "local", ""), 1000);
        assert_eq!(hold("out", "text", "sent", ""), 1000);
        assert_eq!(hold("out", "text", "local", "sensitive"), 2500);
    }

    #[test]
    fn stacking_says_so_for_as_long_as_the_buds() {
        let card = |arg: &str| match ClipToast::default().ipc("stack", arg) {
            Some(Msg::Stacked(on)) => Some(Content::Stack { on }.card()),
            _ => None,
        };
        let (on, off) = (card("on").unwrap(), card("off").unwrap());
        assert_eq!((on.heading, off.heading), ("Stacked", "Unstacked"));
        assert_ne!(on.glyph, off.glyph);
        for c in [&on, &off] {
            assert_eq!(c.hold, Content::Noise(1).card().hold);
            assert!(c.line.is_empty() && c.detail.is_empty());
        }
        assert!(card("").is_none() && ClipToast::default().ipc("toggle", "on").is_none());
    }

    fn player(playing: bool, stopped: bool) -> media::Player {
        media::Player { bus: "x".into(), playing, stopped, ..Default::default() }
    }

    /// Feeds one state and lets it hold.
    fn feed(t: &mut ClipToast, playing: bool, stopped: bool) -> Option<bool> {
        let _ = t.on_media(&[player(playing, stopped)]);
        let epoch = t.players["x"].epoch;
        t.media_held("x", epoch)
    }

    #[test]
    fn only_play_and_pause_are_announced() {
        let mut t = ClipToast::default();
        assert_eq!(feed(&mut t, true, false), None, "appearing says nothing");
        assert_eq!(feed(&mut t, false, false), Some(false));
        assert_eq!(feed(&mut t, true, false), Some(true));
        assert_eq!(feed(&mut t, false, true), None, "a stop is only a baseline");
        assert_eq!(feed(&mut t, true, false), None);
    }

    #[test]
    fn a_flip_back_says_nothing() {
        let mut t = ClipToast::default();
        feed(&mut t, true, false);
        let _ = t.on_media(&[player(false, false)]);
        let first = t.players["x"].epoch;
        let _ = t.on_media(&[player(true, false)]);
        assert_eq!(t.media_held("x", first), None, "superseded");
        let last = t.players["x"].epoch;
        assert_eq!(t.media_held("x", last), None, "back where it was");
    }

    #[test]
    fn cover_takes_the_middle() {
        // 4 × 2: red | green green | red, cut to the green square.
        let (r, g) = ([255, 0, 0, 255], [0, 255, 0, 255]);
        let src: Vec<u8> = [r, g, g, r, r, g, g, r].concat();
        assert_eq!(cover(&src, 4, 2, 1), Some(g.to_vec()));
        assert_eq!(cover(&src, 4, 2, 4).unwrap(), g.repeat(16));
        assert_eq!(cover(&src, 3, 2, 1), None);
    }
}
