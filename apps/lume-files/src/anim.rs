// SPDX-License-Identifier: GPL-3.0-only
//! Motion in lume-files: the shell's tokens and curves (`lume_ui::anim`),
//! and its switch (settings.json `shell_animations`).
//!
//! Every animation is a [`Tween`] kept in the state it animates; the app asks
//! for window frames only while one of them runs (`App::animating`), so at
//! rest there are no frames at all. A frame just redraws: `view` reads each
//! tween's value at `Instant::now()`, and `App::prune` drops the finished ones.

// Until every animation of P4-P6 uses this module.
#![allow(dead_code, unused_imports)]

use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub use lume_ui::anim::{BASE, EXIT, QUICK, SLOW, ease};

/// How the folder swaps list and grid (the lab's "Troca de visualização",
/// still the owner's choice there): the new view comes in over `ms` while
/// the old one leaves in 70 % of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewSwitch {
    /// At once, as the Finder does.
    Instant,
    /// A crossfade, 150 ms.
    Fade,
    /// Fades and comes closer (0.985 to 1; the old one to 1.01), 200 ms.
    Zoom,
    /// Slides in from 24 px right (the old one 24 px left), 220 ms.
    Slide,
}

/// The swap in use until the owner picks one in the lab.
pub const VIEW_SWITCH: ViewSwitch = ViewSwitch::Fade;

impl ViewSwitch {
    pub const fn ms(self) -> u64 {
        match self {
            ViewSwitch::Instant => 0,
            ViewSwitch::Fade => 150,
            ViewSwitch::Zoom => 200,
            ViewSwitch::Slide => 220,
        }
    }

    /// The incoming view's curve (the lab's cubic-béziers: .33,1,.68,1 for
    /// the fade, .22,1,.36,1 for the others).
    pub fn ease(self, t: f32) -> f32 {
        match self {
            ViewSwitch::Fade => ease::out_cubic(t),
            _ => ease::out_quint(t),
        }
    }
}

/// A list folder opening and closing, as the owner picked it in the
/// animation lab ("Files: expandir pasta", option "macOS", 2026-12-11, in
/// place of the earlier variant C): like the Finder's list, the children
/// open together, each revealing its row height over [`EXPAND_IN`]
/// (OutCubic) and fading in over [`EXPAND_FADE`], in place (no slide); the
/// triangle turns 90° in the same time. Closing takes [`EXPAND_OUT`] with
/// `ease::in_out_cubic`, every row at once.
pub const EXPAND_IN: u64 = 200;
pub const EXPAND_FADE: u64 = 120;
pub const EXPAND_STEP: u64 = 0;
pub const EXPAND_SLIDE: f32 = 0.0;
pub const EXPAND_OUT: u64 = 200;

/// A dialog (a modal card over the window) comes in as the owner picked the
/// window preview's card in the animation lab ("Prévia das áreas", 2026-12-11):
/// it grows from [`DIALOG_FROM_SCALE`] on a critically damped spring over
/// [`DIALOG_IN`] while its opacity rises over [`DIALOG_FADE`] (OutQuad); it
/// leaves fading over [`DIALOG_OUT`] with `ease::in_out_cubic`.
pub const DIALOG_IN: u64 = 420;
pub const DIALOG_FADE: u64 = 270;
pub const DIALOG_FROM_SCALE: f32 = 0.94;
pub const DIALOG_OUT: u64 = 225;

/// A dialog's opening and closing ([`DIALOG_IN`] and its siblings).
/// With the animations off it fades in for `REDUCED_OPEN_FADE` and leaves at once.
#[derive(Clone, Copy, Debug)]
pub struct Pop {
    start: Instant,
    opening: bool,
    /// Opacity and scale when the closing began.
    left_at: (f32, f32),
}

impl Pop {
    pub fn open() -> Self {
        Pop { start: Instant::now(), opening: true, left_at: (1.0, 1.0) }
    }

    fn fade_ms(&self) -> u64 {
        lume_ui::anim::open_ms(DIALOG_FADE, enabled())
    }

    fn grow_ms(&self) -> u64 {
        if enabled() { DIALOG_IN } else { 0 }
    }

    fn out_ms(&self) -> u64 {
        lume_ui::anim::exit_ms(DIALOG_OUT, enabled())
    }

    /// (opacity, scale) at `now`.
    pub fn value(&self, now: Instant) -> (f32, f32) {
        let t = now.saturating_duration_since(self.start).as_secs_f32() * 1000.0;
        let frac = |d: u64| if d == 0 { 1.0 } else { (t / d as f32).min(1.0) };
        if self.opening {
            let grow = ease::spring(frac(self.grow_ms()));
            (ease::out_quad(frac(self.fade_ms())), DIALOG_FROM_SCALE + (1.0 - DIALOG_FROM_SCALE) * grow)
        } else {
            (self.left_at.0 * (1.0 - ease::in_out_cubic(frac(self.out_ms()))), self.left_at.1)
        }
    }

    /// Turns around to close, from where it is now.
    pub fn close(&mut self, now: Instant) {
        if self.opening {
            self.left_at = self.value(now);
            self.opening = false;
            self.start = now;
        }
    }

    pub fn running(&self, now: Instant) -> bool {
        let d = if self.opening { self.fade_ms().max(self.grow_ms()) } else { self.out_ms() };
        now < self.start + Duration::from_millis(d)
    }

    /// Fully gone after a close.
    pub fn gone(&self, now: Instant) -> bool {
        !self.opening && !self.running(now)
    }
}

/// settings.json `shell_animations` (default on), read once at startup.
pub fn enabled() -> bool {
    #[cfg(test)]
    if STILL.get() {
        return false;
    }
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let path = dirs::config_dir().map(|d| d.join("lumeos/settings.json"));
        let Some(text) = path.and_then(|p| std::fs::read_to_string(p).ok()) else { return true };
        // `"shell_animations": false` anywhere at the top level; no JSON
        // parser needed for one boolean.
        let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        !compact.contains("\"shell_animations\":false")
    })
}

#[cfg(test)]
thread_local! {
    static STILL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The animations are off in this test until it is dropped.
#[cfg(test)]
pub(crate) fn still() -> impl Drop {
    struct Still;
    impl Drop for Still {
        fn drop(&mut self) {
            STILL.set(false);
        }
    }
    STILL.set(true);
    Still
}

/// A value going from `from` to `to` over `duration`, eased.
#[derive(Clone, Copy, Debug)]
pub struct Tween {
    start: Instant,
    duration: Duration,
    from: f32,
    to: f32,
    curve: fn(f32) -> f32,
}

impl Tween {
    /// `ms` is a token (`QUICK`, `BASE`…); with the animations off the
    /// tween is born finished.
    pub fn new(from: f32, to: f32, ms: u64, curve: fn(f32) -> f32) -> Self {
        let ms = if enabled() { ms } else { 0 };
        Self { start: Instant::now(), duration: Duration::from_millis(ms), from, to, curve }
    }

    /// Like [`Tween::new`], started at `start` instead of now (one start
    /// shared by a whole cascade, read again on every frame).
    pub fn at(start: Instant, from: f32, to: f32, ms: u64, curve: fn(f32) -> f32) -> Self {
        let ms = if enabled() { ms } else { 0 };
        Self { start, duration: Duration::from_millis(ms), from, to, curve }
    }

    /// Starts after `delay_ms` (a cascade's step), holding `from` until then.
    pub fn delayed(mut self, delay_ms: u64) -> Self {
        if enabled() {
            self.start += Duration::from_millis(delay_ms);
        }
        self
    }

    pub fn progress(&self, now: Instant) -> f32 {
        if self.duration.is_zero() {
            return 1.0;
        }
        let t = now.saturating_duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32();
        (self.curve)(t.clamp(0.0, 1.0))
    }

    pub fn value(&self, now: Instant) -> f32 {
        self.from + (self.to - self.from) * self.progress(now)
    }

    pub fn done(&self, now: Instant) -> bool {
        now >= self.start + self.duration
    }

    pub fn target(&self) -> f32 {
        self.to
    }
}
