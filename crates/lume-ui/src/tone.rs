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
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use cosmic::iced::platform_specific::shell::commands::blur::unless_asked;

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
    Some(base.popup_look(tone).on_sheet())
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
/// (`popup_tones` answered `ok` or not, or lume-comp went away), with the
/// `popup_default` of the same answer. Whether that changed what was known of
/// the material.
pub fn confirm(has: bool, popup_default: Option<f32>) -> bool {
    FOLLOWED.store(true, Ordering::Relaxed);
    told_default(popup_default);
    known(has)
}

fn known(has: bool) -> bool {
    let was = COMP.swap(if has { HAS } else { HAS_NOT }, Ordering::Relaxed);
    *ASKED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    was != if has { HAS } else { HAS_NOT }
}

/// Whether a client told it ([`confirm`]), which hears of every change.
static FOLLOWED: AtomicBool = AtomicBool::new(false);

/// Whether the lume-comp running has the popups' material. Asked over its
/// socket (`popup_tones`, 300 ms at most) when nobody told it yet, and again
/// at most every 10 s while it has not, or while no client follows it: it may
/// stop blurring, and start again.
pub fn material_confirmed() -> bool {
    let known_now = COMP.load(Ordering::Relaxed);
    let lately = ASKED.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|at| at.elapsed() < ASK_AGAIN);
    if !to_ask(known_now, lately, FOLLOWED.load(Ordering::Relaxed)) {
        return known_now == HAS;
    }
    // One too busy to answer is still what it was.
    let has = ask_comp().unwrap_or(known_now == HAS);
    known(has);
    has
}

/// What was asked lately is not enough: settings.json is another, and with it
/// what lume-comp answers. One that a client follows tells it by itself.
pub(crate) fn ask_anew() {
    *ASKED.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

fn to_ask(known: u8, lately: bool, followed: bool) -> bool {
    known == UNKNOWN || (!lately && !(known == HAS && followed))
}

/// What it answers now; None: nothing.
fn ask_comp() -> Option<bool> {
    let line = ask_tones()?;
    WINDOW_GLASS.store(if has_window_glass(&line) { HAS } else { HAS_NOT }, Ordering::Relaxed);
    told_default(popup_default(&line));
    lume_tokens::glass_heard(hash(&line).as_deref(), blurring(&line));
    Some(has_material(&line))
}

/// How opaque lume-comp takes a popup's card for while settings.json does not
/// say: what the lume-comp that has the material told with it, if it did.
static DEFAULT: Mutex<Option<f32>> = Mutex::new(None);

fn told_default(opacity: Option<f32>) {
    *DEFAULT.lock().unwrap_or_else(PoisonError::into_inner) = sound(opacity);
}

fn sound(opacity: Option<f32>) -> Option<f32> {
    opacity.filter(|o| *o > 0.0 && *o <= 1.0)
}

/// How opaque a popup's card is, from the value of settings.json
/// `popup_transparency`; None: opaque, without the material (Blur off, a
/// lume-comp without it, no number in the key). Without the key it is what
/// lume-comp says it takes the card for (`popup_default` in its answer to
/// `popup_tones`), so that the two never differ; one that says nothing leaves
/// the material off then, and a clear card would have no glass under it.
pub fn popup_opacity(value: Option<&serde_json::Value>, blur_enabled: bool) -> Option<f32> {
    let opacity = if blur_enabled && material_confirmed() { crate::palette::popup_opacity(value, comp_default) } else { None };
    ON.store(opacity.is_some(), Ordering::Relaxed);
    let solid = popups_solid();
    if SOLID.swap(solid, Ordering::Relaxed) != solid {
        log::info!("lume-ui: the popups are {}", if solid { "solid: the compositor's glass is not of these values" } else { "of glass" });
    }
    cosmic::theme::glass_menus::set_solid(solid);
    unless_asked(solid.then_some(crate::palette::is_solid_namespace));
    opacity
}

/// Whether the material was on the popups when it was last asked.
static ON: AtomicBool = AtomicBool::new(false);
/// What the popups were last told to be, for the log.
static SOLID: AtomicBool = AtomicBool::new(false);

/// Whether the popups are solid, with no glass asked under them: the material
/// is not on them, and what lume-comp would put there is of other values than
/// this program's. In `nevoa` that is whenever it is off (another hash, none,
/// a refusal, no answer, or a word that it blurs nothing); in `hoje`, only
/// where it told another hash, or that.
///
/// Popups, and the layers of [`crate::palette::is_solid_namespace`], open
/// without it by themselves. Who asks for a region itself asks this.
pub fn popups_solid() -> bool {
    solid(crate::tokens::now().nevoa(), lume_tokens::glass_foreign(), ON.load(Ordering::Relaxed))
}

fn solid(nevoa: bool, foreign: bool, on: bool) -> bool {
    (nevoa || foreign) && !on
}

fn comp_default() -> Option<f32> {
    *DEFAULT.lock().unwrap_or_else(PoisonError::into_inner)
}

fn popup_default(answer: &str) -> Option<f32> {
    let v: serde_json::Value = serde_json::from_str(answer.trim()).ok()?;
    Some(v.get("popup_default")?.as_f64()? as f32)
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

/// `ok` and `window_glass`, and no hash: under a window lume-comp's glass is
/// what is behind, blurred, with no colour of its own. The program lays its
/// own over it, so there are no two sets of values to disagree.
fn has_window_glass(answer: &str) -> bool {
    let is = |v: &serde_json::Value, key: &str| v.get(key).and_then(serde_json::Value::as_bool) == Some(true);
    serde_json::from_str::<serde_json::Value>(answer.trim()).is_ok_and(|v| is(&v, "ok") && is(&v, "window_glass"))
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
///
/// And that it is this one's: `popup_glass` is the hash of the values its
/// glass was built with (`lume_tokens::values::popup_glass::STAMP`). With
/// other values the card and the glass under it would not agree, so there is
/// none and the popups are solid. So they are while it blurs nothing
/// (`blurring`): a clear card would leave what is behind it sharp.
pub fn has_material(answer: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(answer.trim()) else { return false };
    v.get("ok").and_then(serde_json::Value::as_bool) == Some(true)
        && lume_tokens::glass_agrees(hash(answer).as_deref())
        && lume_tokens::glass_blurs(blurring(answer))
}

fn blurring(answer: &str) -> Option<bool> {
    serde_json::from_str::<serde_json::Value>(answer.trim()).ok()?.get("blurring")?.as_bool()
}

/// The hash in lume-comp's answer. Something that is no hash is not this one's.
fn hash(answer: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(answer.trim()).ok()?;
    v.get("popup_glass").map(|t| t.as_str().unwrap_or_default().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::TONE_TURN;
    use cosmic::iced::Color;

    /// A window needs no hash, only the word; a popup needs the hash. The
    /// answers are of a lume-comp of the same values, of others, and of one of
    /// before the hash, as the one of 22/12.
    #[test]
    fn a_window_s_glass_is_told_by_itself_and_a_popup_s_by_the_hash() {
        let stamp = lume_tokens::values::popup_glass::STAMP;
        let nevoa = lume_tokens::values::VISUAL == "nevoa";
        for (answer, window, popup) in [
            (format!(r#"{{"ok":true,"window_glass":true,"blurring":true,"popup_glass":"{stamp}"}}"#), true, true),
            // It blurs no popup now: a window's is its own.
            (format!(r#"{{"ok":true,"window_glass":true,"blurring":false,"popup_glass":"{stamp}"}}"#), true, false),
            // Of before it said so.
            (format!(r#"{{"ok":true,"window_glass":true,"popup_glass":"{stamp}"}}"#), true, true),
            (r#"{"ok":true,"window_glass":true,"popup_glass":"0123456789abcdef"}"#.into(), true, false),
            ("{\"ok\":true,\"window_glass\":true,\"tones\":[]}\n".into(), true, !nevoa),
            (format!(r#"{{"ok":true,"blurring":true,"popup_glass":"{stamp}"}}"#), false, true),
            (r#"{"ok":true,"tones":[]}"#.into(), false, !nevoa),
            (r#"{"ok":true,"window_glass":false}"#.into(), false, !nevoa),
            (r#"{"ok":false,"window_glass":true}"#.into(), false, false),
            (r#"{"window_glass":true}"#.into(), false, false),
            (String::new(), false, false),
        ] {
            assert_eq!((has_window_glass(&answer), has_material(&answer)), (window, popup), "{answer}");
        }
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
        let stamp = lume_tokens::values::popup_glass::STAMP;
        assert!(has_material(&format!(r#"{{"ok":true,"popup_glass":"{stamp}","blurring":true,"tones":[]}}"#)));
        assert_eq!(has_material(r#"{"ok":true,"tones":[]}"#), lume_tokens::glass_agrees(None), "from before the hash");
        assert!(!has_material(r#"{"ok":true,"popup_glass":"0123456789abcdef"}"#), "other values");
        assert!(!has_material(r#"{"ok":true,"popup_glass":7}"#));
        assert!(!has_material(&format!(r#"{{"ok":false,"popup_glass":"{stamp}"}}"#)));
        // An older lume-comp: the request is not one it knows.
        assert!(!has_material(r#"{"ok":false,"error":"invalid request: unknown variant `popup_tones`"}"#));
        assert!(!has_material(""));
        assert!(!has_material("garbage"));
    }

    #[test]
    fn popups_are_solid_where_the_glass_is_not_theirs() {
        assert!(solid(true, false, false), "nevoa: no hash, a refusal, no answer");
        assert!(solid(true, true, false) && solid(false, true, false), "another hash");
        assert!(!solid(true, false, true), "the same hash");
        assert!(!solid(false, false, false) && !solid(false, false, true), "today's, as it was");
        assert_eq!(hash(r#"{"ok":true,"popup_glass":"0123456789abcdef"}"#).as_deref(), Some("0123456789abcdef"));
        assert_eq!(hash(r#"{"ok":true,"popup_glass":7}"#).as_deref(), Some(""));
        assert_eq!(hash(r#"{"ok":true,"tones":[]}"#), None);
    }

    #[test]
    fn a_solid_popup_opens_with_no_glass_and_launchpad_keeps_its_own() {
        use cosmic::iced::Rectangle;
        use cosmic::iced::platform_specific::shell::commands::blur::at_open;
        let solid = Some(crate::palette::is_solid_namespace as fn(&str) -> bool);
        let whole = Some(vec![Rectangle { x: 0.0, y: 0.0, width: 1920.0, height: 1080.0 }]);
        // An application's menu, and the bar's, the launcher's.
        assert_eq!(at_open(solid, None, None), Some(Vec::new()));
        for popup in ["lume_control_centre", "lume_launcher_rs", "lume_volume_osd"] {
            assert_eq!(at_open(solid, None, Some(popup)), Some(Vec::new()), "{popup}");
            assert_eq!(at_open(None, None, Some(popup)), None, "{popup}: lume-comp's, as it was");
        }
        // What has a glass of its own.
        assert_eq!(at_open(solid, whole.clone(), Some("lume_launchpad")), whole);
        for own in ["lume_launchpad", "lume_dock", "lume_island", "lume_bar"] {
            assert_eq!(at_open(solid, None, Some(own)), None, "{own}");
        }
    }

    /// Every surface of the material, with the hash the same, another and none.
    #[test]
    fn each_surface_follows_the_hash() {
        use cosmic::iced::platform_specific::shell::commands::blur::at_open;
        let own = lume_tokens::values::popup_glass::STAMP;
        let nevoa = lume_tokens::values::VISUAL == "nevoa";
        for (answer, solid_now) in [
            (format!(r#"{{"ok":true,"blurring":true,"popup_glass":"{own}"}}"#), false),
            (format!(r#"{{"ok":true,"blurring":false,"popup_glass":"{own}"}}"#), true),
            (format!(r#"{{"ok":true,"popup_glass":"{own}"}}"#), false),
            (r#"{"ok":true,"popup_glass":"0123456789abcdef"}"#.to_string(), true),
            (r#"{"ok":true,"tones":[]}"#.to_string(), nevoa),
            (r#"{"ok":false,"error":"unknown op"}"#.to_string(), nevoa),
            (String::new(), nevoa),
        ] {
            let foreign = hash(&answer).is_some_and(|h| h != own) || blurring(&answer) == Some(false);
            assert_eq!(solid(nevoa, foreign, has_material(&answer)), solid_now, "{answer}");
            let without = solid_now.then_some(crate::palette::is_solid_namespace as fn(&str) -> bool);
            let empty = solid_now.then(Vec::new);
            for popup in [
                "lume_control_centre",
                "lume_notification_center",
                "lume_notification_popup",
                "lume_volume_osd",
                "lume_brightness_osd",
                "lume_clip_toast",
                "lume_system_menu",
                "lume_app_menu",
                "lume_wifi_island",
                "lume_launcher_rs",
                "lume_polkit_popover",
                "lume_desktop_menu",
                crate::palette::WIDGET_NAMESPACE,
            ] {
                assert_eq!(at_open(without, None, Some(popup)), empty, "{popup}: {answer}");
            }
            assert_eq!(at_open(without, None, None), empty, "an application's menu: {answer}");
            for its_own in ["lume_launchpad", "lume_dock", "lume_island", "lume_bar"] {
                assert_eq!(at_open(without, None, Some(its_own)), None, "{its_own}: {answer}");
            }
        }
    }

    /// A yes lasts only where a client hears of its end.
    #[test]
    fn it_is_asked_again_where_nobody_follows_it() {
        assert!(to_ask(UNKNOWN, true, true));
        assert!(!to_ask(HAS, true, false) && to_ask(HAS, false, false), "a program that only asks");
        assert!(!to_ask(HAS, false, true), "one that is told");
        assert!(!to_ask(HAS_NOT, true, true) && to_ask(HAS_NOT, false, true));
    }

    #[test]
    fn a_default_is_only_what_lume_comp_says() {
        assert_eq!(popup_default(r#"{"ok":true,"popup_default":0.55,"tones":[]}"#), Some(0.55));
        for silent in [r#"{"ok":true,"window_glass":true,"tones":[]}"#, r#"{"popup_default":"0.55"}"#, r#"{"popup_default":0}"#, r#"{"popup_default":7}"#, ""] {
            assert_eq!(sound(popup_default(silent)), None, "{silent}");
        }
    }
}
