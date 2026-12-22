// SPDX-License-Identifier: GPL-3.0-only
//! The glass sidebar of Files and Settings: the compositor's own blur
//! (`ext-background-effect`) under the sidebar's column, and only there. The
//! rest of the window stays opaque, and declared so, so that what is behind it
//! is still left out.
//!
//! How clear it is comes from Settings > Window Decorations > Opacity and
//! nowhere else: the app's line of settings.json `opacity_exceptions` (focused
//! and unfocused), else the opacity of every window (`hypr_decorations`
//! `activeOpacity` and `inactiveOpacity`). At 100 % the window is as it always
//! was, opaque all over and with no blur asked for; so it is with Blur off, and
//! with a compositor that has no glass for windows
//! ([`crate::tone::window_glass_confirmed`]).
//!
//! One sidebar per process: [`init`] at start, [`reload`] when settings.json
//! changed (`theme::subscription` does it, and sends a palette if that changed
//! anything), and [`Glass::sync`] tells the compositor.

use std::sync::{Mutex, PoisonError};

use cosmic::iced::platform_specific::shell::commands::{blur::blur, opaque::opaque};
use cosmic::iced::{Color, Rectangle, Task, window};
use serde_json::Value;

/// How opaque the sidebar is, focused and not.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opacity {
    pub active: f32,
    pub inactive: f32,
}

impl Opacity {
    pub const SOLID: Self = Self { active: 1.0, inactive: 1.0 };

    /// What settings.json says for `app_id`.
    pub fn from_settings(settings: &Value, app_id: &str) -> Self {
        if settings.get("blur_enabled").and_then(Value::as_bool) != Some(true) {
            return Self::SOLID;
        }
        // The steps Settings offers: 50 to 100 %.
        let read = |v: Option<&Value>| v.and_then(Value::as_f64).map(|o| o.clamp(0.5, 1.0) as f32);
        let exception = settings
            .get("opacity_exceptions")
            .and_then(Value::as_array)
            .and_then(|list| list.iter().find(|e| e.get("class").and_then(Value::as_str) == Some(app_id)));
        let (of, active, inactive) = match exception {
            Some(e) => (Some(e), "active", "inactive"),
            None => (settings.get("hypr_decorations"), "activeOpacity", "inactiveOpacity"),
        };
        let part = |key: &str| read(of.and_then(|o| o.get(key))).unwrap_or(1.0);
        Self { active: part(active), inactive: part(inactive) }
    }

    pub fn of(self, focused: bool) -> f32 {
        if focused { self.active } else { self.inactive }
    }
}

/// The process's app and its opacity as last read.
static CURRENT: Mutex<Option<(&'static str, Opacity)>> = Mutex::new(None);

fn read(app_id: &str) -> Opacity {
    let opacity = crate::theme::settings().map_or(Opacity::SOLID, |v| Opacity::from_settings(&v, app_id));
    // Nobody is asked while there is nothing to be clear.
    if opacity != Opacity::SOLID && !crate::tone::window_glass_confirmed() {
        return Opacity::SOLID;
    }
    opacity
}

/// The app whose sidebar is glass. Before its window opens.
pub fn init(app_id: &'static str) {
    let opacity = read(app_id);
    *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = Some((app_id, opacity));
}

/// Reads settings.json again. Whether the opacity changed; never without
/// [`init`].
pub fn reload() -> bool {
    let Some((app_id, was)) = *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) else { return false };
    let now = read(app_id);
    *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = Some((app_id, now));
    now != was
}

/// How opaque the sidebar of this process is.
pub fn opacity() -> Opacity {
    CURRENT.lock().unwrap_or_else(PoisonError::into_inner).map_or(Opacity::SOLID, |(_, o)| o)
}

/// Farther than any window reaches, and far from overflowing.
const FAR: f32 = 32767.0;

/// What a window told the compositor of its sidebar.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Glass {
    told: Option<(window::Id, f32)>,
}

impl Glass {
    /// Tells the compositor, if there is anything new to tell. `width`: what
    /// the sidebar covers at most. Neither region ends where the window does,
    /// nor moves with the sidebar while it is resized, so none is ever of a
    /// size before: past the window there is nothing, and past the sidebar
    /// the window covers the glass.
    pub fn sync(&mut self, id: window::Id, width: f32, focused: bool) -> Task<()> {
        let want = (opacity().of(focused) < 1.0).then_some((id, width));
        if self.told == want {
            return Task::none();
        }
        self.told = want;
        let [under, solid] = regions(width);
        let clear = want.is_some();
        Task::batch([
            blur(id, clear.then(|| vec![under])),
            opaque(id, clear.then(|| vec![solid])),
        ])
    }
}

/// Where the glass is and where the window is opaque.
fn regions(width: f32) -> [Rectangle; 2] {
    let width = width.ceil();
    [
        Rectangle { x: 0.0, y: 0.0, width, height: FAR },
        Rectangle { x: width, y: 0.0, width: FAR, height: FAR },
    ]
}

/// `color` of the sidebar, as clear as it is now.
pub fn plate(color: Color, focused: bool) -> Color {
    Color { a: color.a * opacity().of(focused), ..color }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FILES: &str = "org.lumeos.Files";

    fn of(settings: Value) -> Opacity {
        Opacity::from_settings(&settings, FILES)
    }

    #[test]
    fn the_exception_of_the_app_wins_over_the_opacity_of_every_window() {
        let every = json!({"activeOpacity": 0.9, "inactiveOpacity": 0.8});
        let list = json!([
            {"class": "org.lumeos.Settings", "active": 0.6, "inactive": 0.6},
            {"class": FILES, "active": 0.7, "inactive": 0.75},
        ]);
        let settings = json!({"blur_enabled": true, "hypr_decorations": every, "opacity_exceptions": list});
        assert_eq!(of(settings), Opacity { active: 0.7, inactive: 0.75 });
        assert_eq!(of(json!({"blur_enabled": true, "hypr_decorations": every})), Opacity { active: 0.9, inactive: 0.8 });
        // An exception at 100 % is solid whatever the others are.
        let solid = json!([{"class": FILES, "active": 1, "inactive": 1}]);
        assert_eq!(
            of(json!({"blur_enabled": true, "hypr_decorations": every, "opacity_exceptions": solid})),
            Opacity::SOLID
        );
    }

    #[test]
    fn it_is_solid_without_blur_or_a_word_in_settings() {
        let list = json!([{"class": FILES, "active": 0.7, "inactive": 0.7}]);
        assert_eq!(of(json!({"blur_enabled": false, "opacity_exceptions": list})), Opacity::SOLID);
        assert_eq!(of(json!({"opacity_exceptions": list})), Opacity::SOLID);
        assert_eq!(of(json!({"blur_enabled": true})), Opacity::SOLID);
        assert_eq!(of(json!({"blur_enabled": true, "opacity_exceptions": [{"class": FILES}]})), Opacity::SOLID);
    }

    #[test]
    fn never_clearer_than_settings_offers() {
        let list = json!([{"class": FILES, "active": 0.1, "inactive": 7}]);
        let o = of(json!({"blur_enabled": true, "opacity_exceptions": list}));
        assert_eq!(o, Opacity { active: 0.5, inactive: 1.0 });
    }

    #[test]
    fn the_glass_and_the_opaque_part_meet_and_never_cross() {
        for width in [248.0, 215.6, 261.0] {
            let [under, solid] = regions(width);
            assert_eq!(under.x + under.width, solid.x);
            assert!(solid.x >= width && under.height >= 16384.0 && solid.width >= 16384.0);
            assert_eq!(solid.x.fract(), 0.0);
        }
    }
}
