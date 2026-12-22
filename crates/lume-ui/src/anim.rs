//! The shell's motion tokens (services/Theme.qml) and the curves its
//! Behaviors use.
//!
//! The live values, not the base ones: `motionScale` 0.75 and a 70 ms floor
//! (Theme.qml, 2026-11-27, "faster and more discreet"), so quick 70, base
//! 135, exit 98, slow 195. The popup tokens are fixed ms, outside the scale
//! on purpose. The overshoots exist as tokens but are 0 since 2026-10-16
//! ("minimal motion: no bounce anywhere"); keep calling them so a change in
//! one place brings the bounce back everywhere.
//!
//! With the shell's animations off (settings.json `shell_animations`), a
//! surface still fades in for [`REDUCED_OPEN_FADE`] (no slide, no scale, no
//! overshoot) and leaves at once: [`open_ms`] and [`exit_ms`].

use std::time::{Duration, Instant};

use cosmic::iced::advanced::subscription::{self, EventStream, Hasher, Recipe};
use cosmic::iced::futures::stream::BoxStream;
use cosmic::iced::{Event, Subscription, window};

/// Theme.motionScale.
pub const MOTION_SCALE: f32 = 0.75;
/// Theme._attentionScale: flashes and pulses keep a slower pace.
pub const ATTENTION_SCALE: f32 = 0.7;
/// Theme._motionFloor: nothing scaled goes under this (the owner's rule).
pub const FLOOR_MS: u64 = 70;

const fn scaled(base: u64, scale_pct: u64) -> u64 {
    let v = (base * scale_pct + 50) / 100;
    if v < FLOOR_MS { FLOOR_MS } else { v }
}

/// Hover colour, border, micro feedback (90 × scale).
pub const QUICK: u64 = scaled(90, 75);
/// THE budget: popup entrance, scale, short slide, halo travel (180 × scale).
pub const BASE: u64 = scaled(180, 75);
/// Exit travel and fade, accelerating (130 × scale).
pub const EXIT: u64 = scaled(130, 75);
/// Long travel and anything settling through an overshoot (260 × scale).
pub const SLOW: u64 = scaled(260, 75);
/// One-shot attention halo (420 × attention scale).
pub const FLASH: u64 = scaled(420, 70);
/// Attention blink (drop target), a half wave.
pub const PULSE: u64 = (320 * 70 + 50) / 100;
/// "Busy" breathing, a half wave.
pub const BREATHE: u64 = (600 * 70 + 50) / 100;
/// One turn of a spinner.
pub const SPIN: u64 = 900;

/// The modal popups' fade (clipboard, emoji…).
pub const POPUP_IN: u64 = 110;
/// Their exit fade, eased both ends.
pub const POPUP_OUT: u64 = 85;
/// The launcher's entrance and exit.
pub const LAUNCHER_IN: u64 = 200;
pub const LAUNCHER_OUT: u64 = 100;
/// The window switcher's entrance.
pub const SWITCHER_IN: u64 = 90;
/// Topbar popups (CC, notification center, popovers, pill islands): Apple
/// Reduce Motion pure cross-dissolve (`260 ms` in / `200 ms` out, `0 px`
/// slide, `1.0` scale — single opacity pass, calm and GPU-friendly).
pub const BAR_POPUP_IN: u64 = 260;
pub const BAR_POPUP_FADE_IN: u64 = 260;
pub const BAR_POPUP_OUT: u64 = 200;
/// The topbar popups' vertical drop from the bar, px (0 = pure Reduce Motion).
pub const BAR_POPUP_SLIDE: f32 = 0.0;
/// The size a topbar popup grows from (1.0 = pure Reduce Motion, no scale).
pub const BAR_POPUP_SCALE: f32 = 1.0;
/// Menus (context menus, the window menu, the tray's): as a Mac's, they
/// show at once and leave with a fade; no slide, no growth (the owner's
/// pick of 2026-12-11).
pub const MENU_IN: u64 = 0;
pub const MENU_OUT: u64 = 150;
/// The open fade that remains with the animations off.
pub const REDUCED_OPEN_FADE: u64 = 80;

/// OutBack coefficients (Theme.overshootSoft/Pop/Snap): 0 today.
pub const OVERSHOOT_SOFT: f32 = 0.0;
pub const OVERSHOOT_POP: f32 = 0.0;
pub const OVERSHOOT_SNAP: f32 = 0.0;

pub const fn ms(v: u64) -> Duration {
    Duration::from_millis(v)
}

/// Theme.openMs: an entrance's duration, the reduced fade when off.
pub fn open_ms(normal: u64, enabled: bool) -> u64 {
    if enabled { normal } else { REDUCED_OPEN_FADE }
}

/// An exit's duration: instant when the animations are off.
pub fn exit_ms(normal: u64, enabled: bool) -> u64 {
    if enabled { normal } else { 0 }
}

/// settings.json `shell_animations` (default on), read once: `false`
/// anywhere at the top level turns the shell's motion off.
pub fn shell_animations() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(read_shell_animations)
}

/// [`shell_animations`] as it is now, for a program that outlives a change of
/// it: it reads the file.
pub fn read_shell_animations() -> bool {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")));
    let Some(text) = config.and_then(|c| std::fs::read_to_string(c.join("lumeos/settings.json")).ok()) else {
        return true;
    };
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    !compact.contains("\"shell_animations\":false")
}

/// Qt's easing curves, t in 0..=1.
pub mod ease {
    pub fn linear(t: f32) -> f32 {
        t.clamp(0.0, 1.0)
    }
    pub fn out_quad(t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        1.0 - (1.0 - t) * (1.0 - t)
    }
    pub fn in_quad(t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        t * t
    }
    pub fn in_out_quad(t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        if t < 0.5 { 2.0 * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(2) / 2.0 }
    }
    pub fn in_out_cubic(t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
    }
    /// A critically damped spring: leaves softly, settles with no swing.
    /// Scaled to reach 1 exactly at t = 1: the bare curve stops 0.47 % short
    /// there, and the last frame jumped that much (2 px over a 430 px morph).
    pub fn spring(t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        let bare = |t: f32| 1.0 - (1.0 + 7.5 * t) * (-7.5 * t).exp();
        if t >= 1.0 { 1.0 } else { (bare(t) / bare(1.0)).min(1.0) }
    }
    pub fn out_cubic(t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        1.0 - (1.0 - t).powi(3)
    }
    pub fn out_quint(t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        1.0 - (1.0 - t).powi(5)
    }
    /// Apple Reduce Motion dissolve curve (~cubic-bezier(0.22, 1, 0.36, 1)).
    pub fn reduce_motion(t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        let u = 1.0 - t;
        1.0 - u * u * u * (1.0 - 0.12 * t)
    }
    /// Qt's OutBack with overshoot `s` (0 is OutCubic-like, no bounce).
    pub fn out_back(t: f32, s: f32) -> f32 {
        let t = t.clamp(0.0, 1.0) - 1.0;
        t * t * ((s + 1.0) * t + s) + 1.0
    }
}

/// The display's frames while something moves: one tick a frame, however many
/// windows the program has.
///
/// `window::frames()` ticks once per window, and every tick is a message: with
/// the bar, the dock and the overlays up, one animation rebuilt all of their
/// views many times over for each frame shown. And on two displays the windows
/// of each are drawn at their own moment of the refresh: the ticks of both
/// came as two uneven steps for every frame shown.
pub fn frames() -> Subscription<Instant> {
    subscription::from_recipe(Frames)
}

/// Redraws of a window this close are of the same frame: under the 6.9 ms of
/// 144 Hz.
const SAME_FRAME: Duration = Duration::from_millis(5);

/// How long after its last frame the window that sets the pace may stay silent
/// while another one is drawn: a frame and a half at 60 Hz. Only the windows
/// that change are drawn, so what set the pace for one animation has nothing to
/// say in the next.
const SILENCE: Duration = Duration::from_millis(25);

/// Whose frames are told: one window's, as a display refreshes evenly and two
/// of them do not refresh together.
#[derive(Debug, Default)]
struct Pace {
    /// The window that sets it, and its last frame.
    leader: Option<(window::Id, Instant)>,
    /// The others drawn since then.
    others: Vec<(window::Id, Instant)>,
}

impl Pace {
    /// Whether `id` redrawn at `at` starts a new frame.
    fn starts_frame(&mut self, id: window::Id, at: Instant) -> bool {
        match self.leader {
            Some((leader, last)) if leader == id => {
                if at.saturating_duration_since(last) < SAME_FRAME {
                    return false;
                }
            }
            Some(_) => match self.others.iter().find(|(other, _)| *other == id) {
                None => {
                    self.others.push((id, at));
                    return false;
                }
                Some((_, last)) if at.saturating_duration_since(*last) < SAME_FRAME => return false,
                // Twice without a frame of the leader's in between: it is on
                // a faster display, or the leader went away.
                Some(_) => {}
            },
            None => {}
        }
        self.leader = Some((id, at));
        self.others.clear();
        true
    }

    /// When to stop waiting for the leader: drawn no more (closed, behind a
    /// blanked display), it would never tick, and nothing else asks the others
    /// to be drawn again.
    fn patience(&self) -> Option<Instant> {
        let (_, other) = self.others.first()?;
        Some(self.leader.map_or(*other, |(_, last)| (last + SILENCE).max(*other)))
    }

    /// The leader is gone: the next one drawn sets the pace.
    fn give_up(&mut self) {
        self.leader = None;
        self.others.clear();
    }
}

struct Frames;

impl Recipe for Frames {
    type Output = Instant;

    fn hash(&self, state: &mut Hasher) {
        use std::hash::Hash;
        std::any::TypeId::of::<Self>().hash(state);
    }

    fn stream(self: Box<Self>, input: EventStream) -> BoxStream<'static, Instant> {
        use cosmic::iced::futures::{StreamExt, stream};

        Box::pin(stream::unfold((input, Pace::default()), |(mut input, mut pace)| async move {
            loop {
                let event = match pace.patience() {
                    Some(until) => match tokio::time::timeout_at(until.into(), input.next()).await {
                        Ok(event) => event?,
                        Err(_) => {
                            pace.give_up();
                            return Some((Instant::now(), (input, pace)));
                        }
                    },
                    None => input.next().await?,
                };
                if let subscription::Event::Interaction {
                    window,
                    event: Event::Window(window::Event::RedrawRequested(at)),
                    ..
                } = event
                    && pace.starts_frame(window, at)
                {
                    return Some((at, (input, pace)));
                }
            }
        }))
    }
}

/// A topbar popup's open/close: in, a short OutQuad fade and a longer
/// OutQuint travel (a slide or a growth, as the caller draws it); out, an
/// InOutQuad fade.
/// With the animations off: the reduced fade in, no travel, an instant exit.
#[derive(Debug, Clone, Copy)]
pub struct Reveal {
    start: Instant,
    opening: bool,
    fade_in: u64,
    travel_in: u64,
    out: u64,
}

impl Reveal {
    /// Starts opening now, with Apple Reduce Motion pure dissolve.
    pub fn open(enabled: bool) -> Self {
        Self::open_with(BAR_POPUP_FADE_IN, 0, BAR_POPUP_OUT, enabled)
    }

    /// Opens immediately at full opacity (used when switching directly between
    /// two already-open topbar popups, avoiding a blank fade gap), and still
    /// fades out calmly with [`BAR_POPUP_OUT`] when closed.
    pub fn instant(enabled: bool) -> Self {
        Reveal {
            start: Instant::now(),
            opening: true,
            fade_in: 0,
            travel_in: 0,
            out: exit_ms(BAR_POPUP_OUT, enabled),
        }
    }

    /// A menu's: at once, out with the menus' fade ([`MENU_IN`], [`MENU_OUT`]).
    /// At once with the animations off too, not the reduced fade.
    pub fn menu(enabled: bool) -> Self {
        Reveal { start: Instant::now(), opening: true, fade_in: MENU_IN, travel_in: 0, out: exit_ms(MENU_OUT, enabled) }
    }

    /// Starts opening now with other tokens (e.g. POPUP_IN/POPUP_IN/POPUP_OUT).
    pub fn open_with(fade_in: u64, travel_in: u64, out: u64, enabled: bool) -> Self {
        Reveal {
            start: Instant::now(),
            opening: true,
            fade_in: open_ms(fade_in, enabled),
            travel_in: if enabled { travel_in } else { 0 },
            out: exit_ms(out, enabled),
        }
    }

    pub fn opening(&self) -> bool {
        self.opening
    }

    /// (opacity 0..1, travel 0..1 where 1 is settled in place).
    pub fn value(&self) -> (f32, f32) {
        let t = self.start.elapsed().as_secs_f32() * 1000.0;
        let frac = |d: u64| if d == 0 { 1.0 } else { (t / d as f32).min(1.0) };
        if self.opening {
            let travel = if self.travel_in == 0 { 1.0 } else { ease::reduce_motion(frac(self.travel_in)) };
            let alpha = if self.fade_in == 0 { 1.0 } else { ease::reduce_motion(frac(self.fade_in)) };
            (alpha, travel)
        } else {
            let c = ease::in_out_quad(frac(self.out));
            (1.0 - c, 1.0)
        }
    }

    /// Still moving: frames are wanted.
    pub fn running(&self) -> bool {
        let d = if self.opening { self.fade_in.max(self.travel_in) } else { self.out };
        self.start.elapsed() < ms(d)
    }

    /// Fully gone after a close.
    pub fn done_closing(&self) -> bool {
        !self.opening && !self.running()
    }

    /// Turns around to close, from the opacity it has now.
    pub fn close(&mut self) {
        if !self.opening {
            return;
        }
        let (a, _) = self.value();
        self.opening = false;
        // InOutQuad from where it is: start the exit as far in as the
        // current opacity says, so a half-open popup does not flash back.
        let back = inverse_in_out_quad(1.0 - a) * self.out as f32;
        self.start = Instant::now() - Duration::from_secs_f32(back / 1000.0);
    }
}

fn inverse_in_out_quad(y: f32) -> f32 {
    let y = y.clamp(0.0, 1.0);
    if y < 0.5 { (y / 2.0).sqrt() } else { 1.0 - ((1.0 - y) * 2.0).sqrt() / 2.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ticks of these redraws: `(window, ms)`.
    fn ticks(redraws: impl IntoIterator<Item = (window::Id, f64)>) -> Vec<f64> {
        let t0 = Instant::now();
        let mut pace = Pace::default();
        redraws
            .into_iter()
            .filter(|(id, ms)| pace.starts_frame(*id, t0 + Duration::from_secs_f64(ms / 1000.0)))
            .map(|(_, ms)| ms)
            .collect()
    }

    #[test]
    fn the_windows_of_one_frame_tick_once() {
        let windows: Vec<_> = (0..7).map(|_| window::Id::unique()).collect();
        // Seven windows redrawn in a burst, at each refresh of 60 Hz.
        let burst = |frame: usize| {
            windows.iter().enumerate().map(move |(n, id)| (*id, frame as f64 * 16.667 + n as f64 * 0.6))
        };
        assert_eq!(ticks((0..10).flat_map(burst)).len(), 10);
        // No frame of a 144 Hz display is missed.
        assert_eq!(ticks((0..10).map(|n| (windows[0], n as f64 * 6.944))).len(), 10);
        // A window drawn twice for the same frame.
        assert_eq!(ticks([(windows[0], 0.0), (windows[0], 1.0), (windows[0], 16.7)]), [0.0, 16.7]);
    }

    #[test]
    fn two_displays_do_not_make_two_frames_of_one() {
        let (a, b) = (window::Id::unique(), window::Id::unique());
        // The same rate, the second one drawn 9 ms after the first.
        let told = ticks((0..20).flat_map(|n| [(a, n as f64 * 16.667), (b, n as f64 * 16.667 + 9.0)]));
        assert_eq!(told.len(), 20);
        assert!(told.windows(2).all(|w| (w[1] - w[0] - 16.667).abs() < 0.01), "{told:?}");
        // A faster display takes the pace over.
        let mut both: Vec<_> = (0..20).map(|n| (a, n as f64 * 16.667)).chain((0..48).map(|n| (b, 1.0 + n as f64 * 6.944))).collect();
        both.sort_by(|x, y| x.1.total_cmp(&y.1));
        let told = ticks(both);
        assert!(told.len() >= 46, "{}", told.len());
        assert!(told.windows(2).skip(2).all(|w| w[1] - w[0] < 7.0), "{told:?}");
    }

    #[test]
    fn a_window_that_goes_away_does_not_stop_the_others() {
        let (a, b) = (window::Id::unique(), window::Id::unique());
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut pace = Pace::default();
        assert!(pace.starts_frame(a, at(0)));
        assert_eq!(pace.patience(), None, "nothing to wait for until another one is drawn");
        assert!(!pace.starts_frame(b, at(3)));
        // The message of the tick at 0 asked for this redraw, and nobody asks
        // for the next one before another tick.
        assert_eq!(pace.patience(), Some(at(0) + SILENCE));
        pace.give_up();
        assert!(pace.starts_frame(b, at(60)));
        // Long silent: there is nothing to wait for.
        assert!(!pace.starts_frame(a, at(500)));
        assert_eq!(pace.patience(), Some(at(500)));
    }

    #[test]
    fn a_menu_shows_at_once_and_fades_out() {
        for enabled in [true, false] {
            let mut r = Reveal::menu(enabled);
            assert_eq!(r.value(), (1.0, 1.0));
            assert!(!r.running());
            r.close();
            assert_eq!(r.running(), enabled, "{enabled}");
            assert!(r.value().0 > 0.95 || !enabled);
        }
    }


    #[test]
    fn live_tokens() {
        assert_eq!((QUICK, BASE, EXIT, SLOW, FLASH), (70, 135, 98, 195, 294));
    }

    #[test]
    fn the_spring_never_swings() {
        let at: Vec<f32> = (0..=100).map(|i| ease::spring(i as f32 / 100.0)).collect();
        assert_eq!((at[0], at[100]), (0.0, 1.0));
        assert!(at.windows(2).all(|w| w[1] >= w[0]) && at[99] > 0.99);
        // No step at the end: the last frames close in on 1 smoothly.
        assert!((1.0 - ease::spring(0.999)) < 1e-4, "{}", ease::spring(0.999));
    }

    #[test]
    fn inverse_matches() {
        for i in 0..=10 {
            let t = i as f32 / 10.0;
            assert!((inverse_in_out_quad(ease::in_out_quad(t)) - t).abs() < 1e-4);
        }
    }

    #[test]
    fn reduced() {
        let r = Reveal::open(false);
        assert_eq!((r.fade_in, r.travel_in, r.out), (REDUCED_OPEN_FADE, 0, 0));
    }
}
