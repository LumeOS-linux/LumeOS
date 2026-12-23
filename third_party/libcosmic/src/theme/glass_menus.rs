// SPDX-License-Identifier: MPL-2.0

//! lume: the menus of the applications that come with LumeOS are made of glass.
//!
//! lume-comp puts its own blur behind every popup of an `org.lumeos.*` window, in the shape of
//! what the popup draws, while Settings > Appearance > Blur is on. A menu on a surface of its own
//! lets that glass through as much as the rest of the shell does (Shell transparency), and is
//! opaque when Blur is off, so that text never shows through unblurred. A menu drawn inside its
//! window has nothing of the compositor behind it, and stays opaque.

use std::{
    fs,
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

/// What the menus have at least, however transparent the shell is (lume-comp's `MIN_MENU_ALPHA`,
/// lume-ui's `popup_alpha`).
const MIN_MENU_ALPHA: f32 = 0.68;

static GLASS: AtomicBool = AtomicBool::new(false);
static SOLID: AtomicBool = AtomicBool::new(false);

/// Whether the menus are opaque though Blur is on: the glass the compositor has is not the one
/// this application is drawn for (lume-ui's `tone::popups_solid`).
pub fn set_solid(solid: bool) {
    SOLID.store(solid, Ordering::Relaxed);
}

/// To be called once, with the application's id: only those lume-comp gives glass to have it.
pub fn set_app_id(app_id: &str) {
    GLASS.store(app_id.starts_with("org.lumeos."), Ordering::Relaxed);
}

/// Whether the application is one of LumeOS, whose popups lume-comp gives glass to.
pub fn is_glass_app() -> bool {
    GLASS.load(Ordering::Relaxed)
}

/// The opacity of a menu on a surface of its own, `None` when it keeps the theme's.
pub fn menu_alpha() -> Option<f32> {
    if !is_glass_app() {
        return None;
    }
    let (shell_opacity, blur) = settings();
    Some(alpha_for(shell_opacity, blur && !SOLID.load(Ordering::Relaxed)))
}

fn alpha_for(shell_opacity: f32, blur: bool) -> f32 {
    if blur {
        shell_opacity.clamp(MIN_MENU_ALPHA, 1.0)
    } else {
        1.0
    }
}

/// Shell transparency and Blur, from `lumeos/settings.json`, read again at most every 250 ms and
/// only when the file changed.
fn settings() -> (f32, bool) {
    const RECHECK: Duration = Duration::from_millis(250);

    struct Cache {
        checked: Instant,
        modified: Option<SystemTime>,
        value: (f32, bool),
    }

    static CACHE: OnceLock<Mutex<Option<Cache>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    if let Some(cache) = cache.as_ref()
        && cache.checked.elapsed() < RECHECK
    {
        return cache.value;
    }
    let path = settings_path();
    let modified = path
        .as_ref()
        .and_then(|path| fs::metadata(path).ok()?.modified().ok());
    let value = match cache.as_ref() {
        Some(cache) if cache.modified == modified => cache.value,
        _ => path
            .and_then(|path| fs::read_to_string(path).ok())
            .map_or((1.0, false), |settings| parse(&settings)),
    };
    *cache = Some(Cache {
        checked: Instant::now(),
        modified,
        value,
    });
    value
}

fn settings_path() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    let config = set("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(set("HOME")?).join(".config")))?;
    Some(config.join("lumeos/settings.json"))
}

/// The same defaults as lume-ui's `theme::read`: opaque, no blur.
fn parse(settings: &str) -> (f32, bool) {
    let Ok(settings) = serde_json::from_str::<serde_json::Value>(settings) else {
        return (1.0, false);
    };
    let opacity = settings
        .get("shell_opacity")
        .and_then(serde_json::Value::as_f64)
        .map_or(1.0, |o| o.clamp(0.5, 1.0) as f32);
    let blur = settings
        .get("blur_enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    (opacity, blur)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menus_follow_shell_transparency_only_with_blur() {
        assert_eq!(alpha_for(0.83, true), 0.83);
        assert_eq!(alpha_for(0.5, true), MIN_MENU_ALPHA);
        assert_eq!(alpha_for(1.0, true), 1.0);
        assert_eq!(alpha_for(0.83, false), 1.0);
    }

    #[test]
    fn settings_are_read_like_lume_ui() {
        assert_eq!(parse(r#"{"shell_opacity":0.83,"blur_enabled":true}"#), (0.83, true));
        assert_eq!(parse(r#"{"shell_opacity":0.1,"blur_enabled":true}"#), (0.5, true));
        assert_eq!(parse(r#"{"blur_enabled":false}"#), (1.0, false));
        assert_eq!(parse("{"), (1.0, false));
    }

    #[test]
    fn only_the_applications_of_lumeos() {
        for (app_id, glass) in [
            ("org.lumeos.Edit", true),
            ("org.lumeos.Files.Chooser", true),
            ("dev.lumeos.Lock", false),
            ("com.system76.CosmicPlayer", false),
        ] {
            set_app_id(app_id);
            assert_eq!(GLASS.load(Ordering::Relaxed), glass, "{app_id}");
        }
        GLASS.store(false, Ordering::Relaxed);
    }
}
