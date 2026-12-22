// SPDX-License-Identifier: GPL-3.0-only
//! The tone of each surface of the popups' material (F70): light (black text
//! on a 246 card) or dark (white text on a 34 card), and the turn between
//! them. The one place a surface's tone changes is [`set`]; every surface of
//! the material draws with [`look_for`]. One per process: the bar's (its
//! popups and the top bar) and lume-desktop's (its widgets).
//!
//! Until told otherwise a surface has the shell's tone (light, unless the
//! shell is dark). lume-comp measures how light what is behind each one is
//! and tells its tone by the layer's namespace: the `popup_tone` event of its
//! IPC, and `popup_tones` for all of them when a client connects
//! (`lume_wm::lume_comp::subscribe_popup_tones`); each one is a [`set`], in
//! the time the event says (`fade_ms`: 0 for the first decision, so that the
//! card and the glass under it never disagree). A surface that closes goes
//! back to the shell's tone ([`forget`]), as lume-comp's does, so that it
//! opens again in step with it. Surfaces that share a namespace (the
//! desktop's widgets) share the last tone told for it.
//!
//! The material itself is on only where lume-comp says it has it
//! ([`material_confirmed`]): its `popup_tones` answered `ok`. An older
//! lume-comp, another compositor or no answer: no material, the look of
//! before, whatever settings.json says.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::palette::{Palette, is_tinted_namespace};

/// A popup's tone, and its way from the last one.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Turn {
    from: f32,
    to: f32,
    at: Instant,
    fade: Duration,
}

impl Turn {
    /// 0 light, 1 dark, at `now`.
    fn at(&self, now: Instant) -> f32 {
        if self.fade.is_zero() {
            return self.to;
        }
        let t = (now.saturating_duration_since(self.at).as_secs_f32() / self.fade.as_secs_f32()).clamp(0.0, 1.0);
        // Ease in and out.
        let t = t * t * (3.0 - 2.0 * t);
        self.from + (self.to - self.from) * t
    }

    fn turning(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.at) < self.fade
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
    fn set(&mut self, namespace: &str, dark: bool, fade: Duration, now: Instant) -> bool {
        let to = if dark { 1.0 } else { 0.0 };
        let from = match self.turns.get(namespace) {
            Some(turn) if turn.to == to => return false,
            Some(turn) => turn.at(now),
            // The first word: from the shell's tone it was drawn in.
            None => self.shell,
        };
        self.turns.insert(namespace.to_string(), Turn { from, to, at: now, fade });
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

/// Sets the tone of the surface of `namespace` (dark or light): it turns to
/// it in `fade` (lume-comp's `fade_ms`; none, at once). Whether that changed
/// anything. The one way in.
pub fn set(namespace: &str, dark: bool, fade: Duration) -> bool {
    tones().set(namespace, dark, fade, Instant::now())
}

/// The surface of `namespace` closed: it opens again in the shell's tone
/// until lume-comp measures it again, as lume-comp's own glass does.
pub fn forget(namespace: &str) -> bool {
    tones().turns.remove(namespace).is_some()
}

/// Every tone forgotten: lume-comp went away or came back, and tells them all
/// again (`popup_tones`).
pub fn forget_all() {
    tones().turns.clear();
}

/// Whether a surface is turning now: the client redraws every frame meanwhile.
pub fn turning() -> bool {
    tones().turning(Instant::now())
}

/// How much of the dark glass the surface of `namespace` is now (0 light, 1
/// dark), if lume-comp told its tone: for those that draw their own colors
/// from it, as the island's lenses (`<namespace>/lens`, F73).
pub fn of(namespace: &str) -> Option<f32> {
    tones().tone(namespace, Instant::now())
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

/// What is known of lume-comp's material: not asked yet, it has it, it has
/// not (or did not answer).
const UNKNOWN: u8 = 0;
const HAS: u8 = 1;
const HAS_NOT: u8 = 2;

static COMP: AtomicU8 = AtomicU8::new(UNKNOWN);
/// When it was last asked and had not, to ask again after [`ASK_AGAIN`].
static ASKED: Mutex<Option<Instant>> = Mutex::new(None);
const ASK_AGAIN: Duration = Duration::from_secs(10);
const ASK_TIMEOUT: Duration = Duration::from_millis(300);

/// What lume-comp said of its material, from a client that follows it
/// (`popup_tones` answered `ok` or not, or lume-comp went away). Whether that
/// changed what was known.
pub fn confirm(has: bool) -> bool {
    // It may be another lume-comp: asked again what a popup is by default.
    *DEFAULT.lock().unwrap_or_else(PoisonError::into_inner) = Told::Unknown;
    known(has)
}

fn known(has: bool) -> bool {
    let was = COMP.swap(if has { HAS } else { HAS_NOT }, Ordering::Relaxed);
    *ASKED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    was != if has { HAS } else { HAS_NOT }
}

/// Whether the lume-comp running has the popups' material. Asked once over
/// its socket (`popup_tones`, 300 ms at most) when nobody told it yet, and
/// again at most every 10 s while it has not.
pub fn material_confirmed() -> bool {
    match COMP.load(Ordering::Relaxed) {
        HAS => return true,
        HAS_NOT if ASKED.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|at| at.elapsed() < ASK_AGAIN) => {
            return false;
        }
        _ => {}
    }
    let has = ask_comp();
    known(has);
    has
}

fn ask_comp() -> bool {
    let Some(line) = ask_tones() else { return false };
    WINDOW_GLASS.store(if has_window_glass(&line) { HAS } else { HAS_NOT }, Ordering::Relaxed);
    *DEFAULT.lock().unwrap_or_else(PoisonError::into_inner) = Told::Said(popup_default(&line));
    has_material(&line)
}

/// How opaque lume-comp takes a popup's card for while settings.json does not
/// say: what it told, if it told one.
#[derive(Clone, Copy)]
enum Told {
    Unknown,
    /// Asked in vain, not to be asked again before [`ASK_AGAIN`].
    Silent(Instant),
    Said(Option<f32>),
}

static DEFAULT: Mutex<Told> = Mutex::new(Told::Unknown);

/// How opaque a popup's card is, from the value of settings.json
/// `popup_transparency`; None: opaque, without the material (Blur off, a
/// lume-comp without it, no number in the key). Without the key it is what
/// lume-comp says it takes the card for (`popup_default` in its answer to
/// `popup_tones`), so that the two never differ; one that says nothing leaves
/// the material off then, and a clear card would have no glass under it.
pub fn popup_opacity(value: Option<&serde_json::Value>, blur_enabled: bool) -> Option<f32> {
    if !blur_enabled || !material_confirmed() {
        return None;
    }
    crate::palette::popup_opacity(value, comp_default)
}

fn comp_default() -> Option<f32> {
    let mut told = DEFAULT.lock().unwrap_or_else(PoisonError::into_inner);
    let ask = match *told {
        Told::Said(opacity) => return opacity,
        Told::Silent(at) => at.elapsed() >= ASK_AGAIN,
        Told::Unknown => true,
    };
    if ask {
        *told = ask_tones().map_or_else(|| Told::Silent(Instant::now()), |line| Told::Said(popup_default(&line)));
    }
    if let Told::Said(opacity) = *told { opacity } else { None }
}

fn popup_default(answer: &str) -> Option<f32> {
    let v: serde_json::Value = serde_json::from_str(answer.trim()).ok()?;
    let opacity = v.get("popup_default")?.as_f64()? as f32;
    (opacity > 0.0 && opacity <= 1.0).then_some(opacity)
}

static WINDOW_GLASS: AtomicU8 = AtomicU8::new(UNKNOWN);

/// Whether the lume-comp running puts its glass under the region a window of
/// the shell asks for (`crate::sidebar`), whatever the theme says of windows:
/// `window_glass` in its answer to `popup_tones`. An older one would leave
/// what is behind sharp. Asked until it answers, at most every 10 s, then never
/// again: with another lume-comp comes another session.
pub fn window_glass_confirmed() -> bool {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if WINDOW_GLASS.load(Ordering::Relaxed) == UNKNOWN {
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        if last.is_none_or(|at| at.elapsed() >= ASK_AGAIN) {
            if let Some(line) = ask_tones() {
                WINDOW_GLASS.store(if has_window_glass(&line) { HAS } else { HAS_NOT }, Ordering::Relaxed);
            }
            *last = Some(Instant::now());
        }
    }
    WINDOW_GLASS.load(Ordering::Relaxed) == HAS
}

fn has_window_glass(answer: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(answer.trim())
        .is_ok_and(|v| v.get("window_glass").and_then(serde_json::Value::as_bool) == Some(true))
}

/// lume-comp's answer to `popup_tones`; None: there is none, or it did not.
fn ask_tones() -> Option<String> {
    let path = crate::lights::lume_comp_socket()?;
    let answer = || -> std::io::Result<String> {
        let mut stream = UnixStream::connect(&path)?;
        stream.set_read_timeout(Some(ASK_TIMEOUT))?;
        stream.set_write_timeout(Some(ASK_TIMEOUT))?;
        stream.write_all(b"{\"op\":\"popup_tones\"}\n")?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        Ok(line)
    };
    answer().ok()
}

/// Whether lume-comp's answer to `popup_tones` says it has the material: an
/// older one refuses the request (`ok` false).
pub fn has_material(answer: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(answer.trim())
        .ok()
        .and_then(|v| v.get("ok")?.as_bool())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::TONE_TURN;
    use cosmic::iced::Color;

    #[test]
    fn only_a_lume_comp_that_says_so_has_glass_for_windows() {
        assert!(has_window_glass("{\"ok\":true,\"window_glass\":true,\"tones\":[]}\n"));
        assert!(!has_window_glass(r#"{"ok":true,"tones":[]}"#));
        assert!(!has_window_glass(r#"{"ok":false,"error":"unknown op"}"#));
        assert!(!has_window_glass(""));
    }

    #[test]
    fn a_popup_turns_in_the_time_lume_comp_says() {
        let t0 = Instant::now();
        let mut tones = Tones::default();
        assert_eq!(tones.tone("lume_wifi_island", t0), None);
        // Told first what it was drawn in (the shell's light): no turn.
        assert!(tones.set("lume_wifi_island", false, Duration::ZERO, t0));
        assert!(!tones.turning(t0));
        assert!(!tones.set("lume_wifi_island", false, TONE_TURN, t0), "the same tone: nothing");
        assert_eq!(tones.tone("lume_wifi_island", t0), Some(0.0));
        assert!(!tones.turning(t0));
        assert!(tones.set("lume_wifi_island", true, TONE_TURN, t0));
        assert!(tones.turning(t0));
        let half = tones.tone("lume_wifi_island", t0 + TONE_TURN / 2).unwrap();
        assert!((half - 0.5).abs() < 1e-3, "{half}");
        assert_eq!(tones.tone("lume_wifi_island", t0 + TONE_TURN), Some(1.0));
        assert!(!tones.turning(t0 + TONE_TURN));
        // Back halfway through: from where it is.
        tones.set("lume_wifi_island", false, TONE_TURN, t0 + TONE_TURN * 2);
        tones.set("lume_wifi_island", true, TONE_TURN, t0 + TONE_TURN * 2 + TONE_TURN / 2);
        let from = tones.tone("lume_wifi_island", t0 + TONE_TURN * 2 + TONE_TURN / 2).unwrap();
        assert!((from - 0.5).abs() < 1e-3, "{from}");
        // The first decision comes with no fade: there at once, as lume-comp's glass.
        let mut tones = Tones::default();
        assert!(tones.set("lume_control_centre", true, Duration::ZERO, t0));
        assert!(!tones.turning(t0));
        assert_eq!(tones.tone("lume_control_centre", t0), Some(1.0));
    }

    #[test]
    fn a_closed_popup_opens_again_in_the_shells_tone() {
        let t0 = Instant::now();
        let mut tones = Tones::default();
        tones.set("lume_control_centre", true, Duration::ZERO, t0);
        assert_eq!(tones.tone("lume_control_centre", t0), Some(1.0));
        tones.turns.remove("lume_control_centre");
        assert_eq!(tones.tone("lume_control_centre", t0), None, "the shell's, as lume-comp's BlurState::unmapped");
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
        assert!(look_for("lume_dock/part", &on).is_some(), "the Dock's cards");
        assert!(look_for("lume_launchpad/part", &on).is_some(), "the launchpad's folders and menu");
        assert!(look_for("lume_dock/part", &off).is_none(), "material off");
        assert!(look_for("lume_island", &on).is_none());
    }

    #[test]
    fn only_a_lume_comp_that_answers_ok_has_the_material() {
        assert!(has_material(r#"{"ok":true,"tones":[]}"#));
        // An older lume-comp: the request is not one it knows.
        assert!(!has_material(r#"{"ok":false,"error":"invalid request: unknown variant `popup_tones`"}"#));
        assert!(!has_material(""));
        assert!(!has_material("garbage"));
    }

    #[test]
    fn a_default_is_only_what_lume_comp_says() {
        assert_eq!(popup_default(r#"{"ok":true,"popup_default":0.55,"tones":[]}"#), Some(0.55));
        for silent in [r#"{"ok":true,"window_glass":true,"tones":[]}"#, r#"{"popup_default":"0.55"}"#, r#"{"popup_default":0}"#, r#"{"popup_default":7}"#, ""] {
            assert_eq!(popup_default(silent), None, "{silent}");
        }
    }
}
