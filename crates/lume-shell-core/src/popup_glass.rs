//! The popups' material (F70): Settings > Appearance > Popup transparency and
//! Popup blur, as settings.json keeps them (`popup_transparency`, an OPACITY
//! of the card from 0.2 to 1, as `dock_transparency`; `popup_blur_strength`,
//! lume-comp's steps 1 to 10). lume-comp reads both (`lume::glass`); the bar
//! draws its popups' cards at that opacity (`lume_ui::palette::PopupGlass`).
//!
//! The Spotlight is of the same material, at Popup transparency, with a blur
//! of its own: Spotlight blur (`spotlight_blur_strength`, the same steps),
//! stronger than the popups' unless Settings says otherwise (22/12).
//!
//! The material is on by default: [`seed`] writes the approved opacity once
//! the key is missing (a new account, or one from before F70), when the bar
//! hears the running lume-comp has the material (its `popup_tones` answers
//! `ok`); never under an older lume-comp or another compositor. Without the key lume-comp and the bar both keep the old opaque
//! popups, so the seed is what turns it on; Settings never removes the key,
//! it only changes it (a card fully opaque is the way back to opaque).

use std::path::Path;

use lume_settings_core::store::Store;
use serde_json::json;

pub const TRANSPARENCY_KEY: &str = "popup_transparency";
pub const BLUR_KEY: &str = "popup_blur_strength";
/// The card's opacity the owner chose (22/12): 45 % transparency. It was the
/// Dock's 0.335 (21/12). lume-comp's `Tint::BASE` is the same, and its test
/// `the_popup_defaults_are_the_clients` pins both.
pub const TRANSPARENCY_DEFAULT: f32 = 0.55;
/// Never quite clear, so that lume-comp's tint has a card to work with.
pub const TRANSPARENCY_MIN: f32 = 0.2;
/// lume-comp's own blur for the popups unless Settings says otherwise
/// (sigma 21.0, the owner's 60 % of 22/12; it was 3, sigma 8.0), and the
/// range Settings offers. lume-comp's popups' line of `OWN_STRENGTH` is the
/// same.
pub const BLUR_STRENGTH_DEFAULT: u8 = 6;
pub const BLUR_STRENGTH_MAX: u8 = 10;
pub const SPOTLIGHT_BLUR_KEY: &str = "spotlight_blur_strength";
/// lume-comp's own blur for the Spotlight unless Settings says otherwise
/// (sigma 26.7), never under the popups': over a window full of text and
/// controls the list does not compete with what is behind. lume-comp's
/// Spotlight line of `OWN_STRENGTH` is the same.
pub const SPOTLIGHT_BLUR_STRENGTH_DEFAULT: u8 = 8;

/// What Settings > Appearance says about the popups.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopupGlassConfig {
    /// How opaque a popup's card is; None: the material is off (no key).
    pub transparency: Option<f32>,
    pub blur_strength: u8,
    /// The Spotlight's, apart from the popups'.
    pub spotlight_blur_strength: u8,
}

impl PopupGlassConfig {
    pub fn from_store(s: &Store) -> Self {
        Self {
            transparency: s
                .get(TRANSPARENCY_KEY)
                .and_then(serde_json::Value::as_f64)
                .filter(|v| v.is_finite())
                .map(|v| (v as f32).clamp(TRANSPARENCY_MIN, 1.0)),
            blur_strength: s
                .i64(BLUR_KEY, i64::from(BLUR_STRENGTH_DEFAULT))
                .clamp(1, i64::from(BLUR_STRENGTH_MAX)) as u8,
            spotlight_blur_strength: s
                .i64(SPOTLIGHT_BLUR_KEY, i64::from(SPOTLIGHT_BLUR_STRENGTH_DEFAULT))
                .clamp(1, i64::from(BLUR_STRENGTH_MAX)) as u8,
        }
    }

    /// The card's opacity Settings shows: the approved one while off.
    pub fn transparency_or_default(&self) -> f32 {
        self.transparency.unwrap_or(TRANSPARENCY_DEFAULT)
    }
}

/// Writes the approved opacity when settings.json at `path` has no
/// `popup_transparency` yet, keeping every other key (and a missing or broken
/// file as it is). Whether it wrote.
pub fn seed(path: &Path) -> bool {
    let mut store = Store::open(path);
    if !store.is_read() || store.get(TRANSPARENCY_KEY).is_some() {
        return false;
    }
    let mut wrote = false;
    let result = store.write_with(|m| {
        if !m.contains_key(TRANSPARENCY_KEY) {
            // 0.55 as written, not the f32's 0.550000011920929.
            m.insert(TRANSPARENCY_KEY.to_string(), json!((f64::from(TRANSPARENCY_DEFAULT) * 1000.0).round() / 1000.0));
            wrote = true;
        }
    });
    if let Err(e) = result {
        log::warn!("popup material: {TRANSPARENCY_KEY} not written: {e}");
        return false;
    }
    wrote
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str, json: Option<&str>) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("lume-popup-glass-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        if let Some(json) = json {
            std::fs::write(&path, json).unwrap();
        }
        path
    }

    #[test]
    fn the_keys_are_read_with_their_floor_and_steps() {
        let read = |json: &str| {
            let path = tmp("read", Some(json));
            let c = PopupGlassConfig::from_store(&Store::open(&path));
            std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
            (c.transparency, c.blur_strength)
        };
        assert_eq!(read("{}"), (None, BLUR_STRENGTH_DEFAULT));
        assert_eq!(read(r#"{"popup_transparency":0.335,"popup_blur_strength":5}"#), (Some(0.335), 5));
        assert_eq!(read(r#"{"popup_transparency":0.05,"popup_blur_strength":0}"#), (Some(TRANSPARENCY_MIN), 1));
        assert_eq!(read(r#"{"popup_transparency":3,"popup_blur_strength":99}"#), (Some(1.0), BLUR_STRENGTH_MAX));
        assert_eq!(read(r#"{"popup_transparency":"x"}"#), (None, BLUR_STRENGTH_DEFAULT));
        // The owner's defaults (22/12), as lume-comp has them: `Tint::BASE` and the popups' line
        // of `OWN_STRENGTH` (its test `the_popup_defaults_are_the_clients`).
        assert_eq!((TRANSPARENCY_DEFAULT, BLUR_STRENGTH_DEFAULT), (0.55, 6));
    }

    /// The Spotlight's blur is its own key, 8 unless it says otherwise, in
    /// the same steps, never under the popups' by default; the popups' does
    /// not move it, nor it theirs. lume-comp's Spotlight line of
    /// `OWN_STRENGTH` is the same (`the_spotlight_has_a_strength_of_its_own`).
    #[test]
    fn the_spotlight_blur_is_its_own() {
        let read = |json: &str| {
            let path = tmp("spotlight", Some(json));
            let c = PopupGlassConfig::from_store(&Store::open(&path));
            std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
            (c.blur_strength, c.spotlight_blur_strength)
        };
        assert_eq!((SPOTLIGHT_BLUR_KEY, SPOTLIGHT_BLUR_STRENGTH_DEFAULT), ("spotlight_blur_strength", 8));
        assert!(SPOTLIGHT_BLUR_STRENGTH_DEFAULT >= BLUR_STRENGTH_DEFAULT);
        assert_eq!(read("{}"), (6, 8));
        assert_eq!(read(r#"{"popup_transparency":0.53,"popup_blur_strength":3}"#), (3, 8), "a value of the owner's stays");
        assert_eq!(read(r#"{"spotlight_blur_strength":10}"#), (6, 10));
        assert_eq!(read(r#"{"popup_blur_strength":5,"spotlight_blur_strength":0}"#), (5, 1));
        assert_eq!(read(r#"{"spotlight_blur_strength":99}"#), (6, BLUR_STRENGTH_MAX));
    }

    /// On by default: a new account's seed (or one from before F70) gets the
    /// owner's default (0.55) once, with every other key kept; a value of the
    /// owner's is never touched.
    #[test]
    fn the_material_is_seeded_on_once() {
        let path = tmp("seed", Some(r#"{"theme":"dark","blur_enabled":true,"dock_favorites":["a"]}"#));
        assert!(seed(&path));
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["popup_transparency"], json!(0.55));
        assert_eq!(v["theme"], json!("dark"));
        assert_eq!(v["dock_favorites"], json!(["a"]));
        assert!(!seed(&path), "once");
        std::fs::write(&path, r#"{"popup_transparency":0.8}"#).unwrap();
        assert!(!seed(&path));
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["popup_transparency"], json!(0.8));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        // No file (no account yet) or a broken one: left alone.
        let none = tmp("none", None);
        assert!(!seed(&none));
        assert!(!none.exists());
        let broken = tmp("broken", Some("{not json"));
        assert!(!seed(&broken));
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), "{not json");
    }
}
