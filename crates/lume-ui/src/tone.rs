// SPDX-License-Identifier: GPL-3.0-only
//! The tone of each surface of the popups' material (F70): light (black text
//! on a 246 card) or dark (white text on a 34 card), and the 150 ms turn
//! between them. The one place a surface's tone changes is [`set`]; every
//! surface of the material draws with [`look_for`]. One per process: the
//! bar's (its popups and the top bar) and lume-desktop's (its widgets).
//!
//! Until told otherwise a surface has the shell's tone (light, unless the
//! shell is dark). lume-comp measures how light what is behind each one is
//! and tells its tone by the layer's namespace: the `popup_tone` event of its
//! IPC, and `popup_tones` for all of them when a client connects
//! (`lume_wm::lume_comp::subscribe_popup_tones`); each one is a [`set`].
//! Surfaces that share a namespace (the desktop's widgets) share the last
//! tone told for it.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use crate::palette::{Palette, TONE_TURN, is_tinted_namespace};

/// A popup's tone, and its way from the last one.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Turn {
    from: f32,
    to: f32,
    at: Instant,
}

impl Turn {
    /// 0 light, 1 dark, at `now`.
    fn at(&self, now: Instant) -> f32 {
        let t = (now.saturating_duration_since(self.at).as_secs_f32() / TONE_TURN.as_secs_f32()).clamp(0.0, 1.0);
        // Ease in and out.
        let t = t * t * (3.0 - 2.0 * t);
        self.from + (self.to - self.from) * t
    }

    fn turning(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.at) < TONE_TURN
    }
}

/// The tones told, by namespace, and the shell's (what a popup not told yet
/// has, as last drawn).
#[derive(Debug, Default)]
struct Tones {
    turns: BTreeMap<String, Turn>,
    shell: f32,
}

impl Tones {
    fn set(&mut self, namespace: &str, dark: bool, now: Instant) -> bool {
        let to = if dark { 1.0 } else { 0.0 };
        let from = match self.turns.get(namespace) {
            Some(turn) if turn.to == to => return false,
            Some(turn) => turn.at(now),
            // The first word: from the shell's tone it was drawn in.
            None => self.shell,
        };
        self.turns.insert(namespace.to_string(), Turn { from, to, at: now });
        true
    }

    fn tone(&self, namespace: &str, now: Instant) -> Option<f32> {
        self.turns.get(namespace).map(|turn| turn.at(now))
    }

    fn turning(&self, now: Instant) -> bool {
        self.turns.values().any(|turn| turn.turning(now))
    }
}

static TONES: Mutex<Tones> = Mutex::new(Tones { turns: BTreeMap::new(), shell: 0.0 });

fn tones() -> std::sync::MutexGuard<'static, Tones> {
    TONES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sets the tone of the popup of `namespace` (dark or light): it turns to it
/// in 150 ms. Whether that changed anything. The one way in.
pub fn set(namespace: &str, dark: bool) -> bool {
    tones().set(namespace, dark, Instant::now())
}

/// Whether a popup is turning now: the bar redraws every frame meanwhile.
pub fn turning() -> bool {
    tones().turning(Instant::now())
}

/// The look a surface of `namespace` draws with: of the popups' material,
/// at its tone, if lume-comp tints it like the popups and the material is
/// on; None otherwise (it draws with `base`).
pub fn look_for(namespace: &str, base: &Palette) -> Option<Palette> {
    if base.popup_opacity.is_none() || !is_tinted_namespace(namespace) {
        return None;
    }
    let mut tones = tones();
    tones.shell = base.popup_tone();
    let tone = tones.tone(namespace, Instant::now()).unwrap_or(tones.shell);
    Some(base.popup_look(tone))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::Color;

    #[test]
    fn a_popup_turns_in_150_ms() {
        let t0 = Instant::now();
        let mut tones = Tones::default();
        assert_eq!(tones.tone("lume_wifi_island", t0), None);
        // Told first what it was drawn in (the shell's light): no turn.
        assert!(tones.set("lume_wifi_island", false, t0));
        assert!(!tones.turning(t0));
        assert!(!tones.set("lume_wifi_island", false, t0), "the same tone: nothing");
        assert_eq!(tones.tone("lume_wifi_island", t0), Some(0.0));
        assert!(!tones.turning(t0));
        assert!(tones.set("lume_wifi_island", true, t0));
        assert!(tones.turning(t0));
        let half = tones.tone("lume_wifi_island", t0 + TONE_TURN / 2).unwrap();
        assert!((half - 0.5).abs() < 1e-3, "{half}");
        assert_eq!(tones.tone("lume_wifi_island", t0 + TONE_TURN), Some(1.0));
        assert!(!tones.turning(t0 + TONE_TURN));
        // Back halfway through: from where it is.
        tones.set("lume_wifi_island", false, t0 + TONE_TURN * 2);
        tones.set("lume_wifi_island", true, t0 + TONE_TURN * 2 + TONE_TURN / 2);
        let from = tones.tone("lume_wifi_island", t0 + TONE_TURN * 2 + TONE_TURN / 2).unwrap();
        assert!((from - 0.5).abs() < 1e-3, "{from}");
        // Told first another tone than the shell's: it turns from the shell's.
        tones.set("lume_control_centre", true, t0);
        assert!(tones.turning(t0));
        assert_eq!(tones.tone("lume_control_centre", t0), Some(0.0));
    }

    #[test]
    fn only_popups_of_the_material_get_its_look() {
        let accent = Color::from_rgb8(0x3E, 0x86, 0xBE);
        let off = Palette::new_with_blur(false, accent, 1.0, true);
        assert!(look_for("lume_control_centre", &off).is_none(), "material off");
        let on = off.with_popup_material(Some(0.335));
        let look = look_for("lume_control_centre", &on).expect("a popup");
        assert!(look.glass.is_some() && !look.dark, "the shell's tone, light");
        assert!(look_for("lume_bar", &on).is_some(), "the top bar");
        assert!(look_for("lume_desktop_widget", &on).is_some(), "the widgets");
        assert!(look_for("lume_dock", &on).is_none());
        assert!(look_for("lume_island", &on).is_none());
    }
}
