// SPDX-License-Identifier: GPL-3.0-only
//! The glass sidebar of Files and Settings, and the Monitor's glass toolbar:
//! the compositor's own blur (`ext-background-effect`) under the sidebar's
//! column or the toolbar's strip, and only there. The rest of the window stays opaque, and declared so, so that what is behind it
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
//! One sidebar per process. The app's `view` draws it ([`plate`]) and declares
//! it ([`declare`]) from the same state, so the compositor has the blur and the
//! opaque part in the very commit of the frame that draws them.

use std::sync::{Mutex, PoisonError};

use cosmic::iced::platform_specific::shell::commands::glass::{Glass, set_glass};
use cosmic::iced::{Color, Event, Rectangle, event, window};
use serde_json::Value;

/// How opaque the sidebar is, focused and not.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opacity {
    pub active: f32,
    pub inactive: f32,
}

impl Opacity {
    pub const SOLID: Self = Self { active: 1.0, inactive: 1.0 };

    /// What settings.json (`get`, by key) says for `app_id`.
    pub fn from_settings<'a>(get: impl Fn(&str) -> Option<&'a Value>, app_id: &str) -> Self {
        // On unless it says otherwise, as for lume-comp.
        if get("blur_enabled").and_then(Value::as_bool) == Some(false) {
            return Self::SOLID;
        }
        // The steps Settings offers: 50 to 100 %.
        let read = |v: Option<&Value>| v.and_then(Value::as_f64).map(|o| o.clamp(0.5, 1.0) as f32);
        let exception = get("opacity_exceptions")
            .and_then(Value::as_array)
            .and_then(|list| list.iter().find(|e| e.get("class").and_then(Value::as_str) == Some(app_id)));
        let (of, active, inactive) = match exception {
            Some(e) => (Some(e), "active", "inactive"),
            None => (get("hypr_decorations"), "activeOpacity", "inactiveOpacity"),
        };
        let part = |key: &str| read(of.and_then(|o| o.get(key))).unwrap_or(1.0);
        Self { active: part(active), inactive: part(inactive) }
    }

    pub fn of(self, focused: bool) -> f32 {
        if focused { self.active } else { self.inactive }
    }
}

/// The process's sidebar.
#[derive(Debug)]
struct Sidebar {
    /// Who follows settings.json by [`reload`].
    app_id: Option<&'static str>,
    opacity: Opacity,
    fullscreen: bool,
}

static SIDEBAR: Mutex<Sidebar> = Mutex::new(Sidebar { app_id: None, opacity: Opacity::SOLID, fullscreen: false });

fn sidebar() -> std::sync::MutexGuard<'static, Sidebar> {
    SIDEBAR.lock().unwrap_or_else(PoisonError::into_inner)
}

fn confirmed(opacity: Opacity) -> Opacity {
    // Nobody is asked while there is nothing to be clear.
    if opacity != Opacity::SOLID && !crate::tone::window_glass_confirmed() {
        return Opacity::SOLID;
    }
    opacity
}

fn read(app_id: &str) -> Opacity {
    crate::theme::settings()
        .map_or(Opacity::SOLID, |v| confirmed(Opacity::from_settings(|key| v.get(key), app_id)))
}

/// For an app that has settings.json at hand: what it says now.
pub fn apply<'a>(app_id: &str, get: impl Fn(&str) -> Option<&'a Value>) {
    let opacity = confirmed(Opacity::from_settings(get, app_id));
    sidebar().opacity = opacity;
}

/// For one that has not: reads it, and `theme::subscription` tells when to
/// [`reload`]. Before its window opens.
pub fn init(app_id: &'static str) {
    sidebar().app_id = Some(app_id);
    reload();
}

/// Reads settings.json again. In the app's `update`: what is drawn changes
/// with it.
pub fn reload() {
    let app_id = sidebar().app_id;
    if let Some(app_id) = app_id {
        let opacity = read(app_id);
        sidebar().opacity = opacity;
    }
}

/// Whether settings.json says something new to who called [`init`].
pub(crate) fn is_outdated() -> bool {
    let app_id = sidebar().app_id;
    app_id.is_some_and(|app_id| read(app_id) != sidebar().opacity)
}

/// The window is in full screen or not: there the compositor draws nothing
/// behind it, and the sidebar is solid.
pub fn set_fullscreen(fullscreen: bool) {
    sidebar().fullscreen = fullscreen;
}

/// The window's new state, whether it is in full screen: for
/// [`set_fullscreen`].
pub fn fullscreen_event(event: &Event) -> Option<bool> {
    use cosmic::cctk::sctk::reexports::csd_frame::WindowState;
    match event {
        Event::PlatformSpecific(event::PlatformSpecific::Wayland(event::wayland::Event::Window(
            event::wayland::WindowEvent::WindowState(state),
        ))) => Some(state.contains(WindowState::FULLSCREEN)),
        _ => None,
    }
}

/// How opaque the sidebar is now.
pub fn alpha(focused: bool) -> f32 {
    let sidebar = sidebar();
    if sidebar.fullscreen { 1.0 } else { sidebar.opacity.of(focused) }
}

/// Farther than any window reaches, and far from overflowing.
const FAR: f32 = 32767.0;

/// Tells the compositor of the sidebar, `width` wide, with the next frame.
/// From the `view` that draws it.
pub fn declare(id: window::Id, width: f32, focused: bool) {
    set_glass(id, (alpha(focused) < 1.0).then(|| regions(width)));
}

/// The same of a toolbar, `height` high along the window's top.
pub fn declare_top(id: window::Id, height: f32, focused: bool) {
    set_glass(id, (alpha(focused) < 1.0).then(|| regions_top(height)));
}

fn regions_top(height: f32) -> Glass {
    let height = height.ceil();
    Glass {
        blur: vec![Rectangle { x: 0.0, y: 0.0, width: FAR, height }],
        opaque: vec![Rectangle { x: 0.0, y: height, width: FAR, height: FAR }],
    }
}

/// Where the glass is and where the window is opaque. Neither ends where the
/// window does: past it there is nothing.
fn regions(width: f32) -> Glass {
    let width = width.ceil();
    Glass {
        blur: vec![Rectangle { x: 0.0, y: 0.0, width, height: FAR }],
        opaque: vec![Rectangle { x: width, y: 0.0, width: FAR, height: FAR }],
    }
}

/// `width` on a whole pixel, never wider: nothing is under where a glass
/// sidebar and the page meet, and it would shine through.
pub fn whole(width: f32, scale: f32) -> f32 {
    let scale = scale.max(1.0);
    // Not a pixel less for what it is a hair under.
    (width * scale + 1e-3).floor() / scale
}

/// `color` of the sidebar, as clear as it is now.
pub fn plate(color: Color, focused: bool) -> Color {
    Color { a: color.a * alpha(focused), ..color }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FILES: &str = "org.lumeos.Files";

    fn of(settings: Value) -> Opacity {
        Opacity::from_settings(|key| settings.get(key), FILES)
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
        // Blur is on where nothing is said of it, as in lume-comp and in Appearance.
        assert_eq!(of(json!({"opacity_exceptions": list})), Opacity { active: 0.7, inactive: 0.7 });
        assert_eq!(of(json!({"blur_enabled": false, "opacity_exceptions": list})), Opacity::SOLID);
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
        for width in [248.0, 215.6, 260.0] {
            let Glass { blur, opaque } = regions(width);
            let ([blur], [opaque]) = (&blur[..], &opaque[..]) else { panic!() };
            assert_eq!(blur.x + blur.width, opaque.x);
            assert!(opaque.x >= width && opaque.x - width < 1.0 && opaque.x.fract() == 0.0);
            assert!(blur.height >= 16384.0 && opaque.width >= 16384.0);
        }
    }

    #[test]
    fn a_toolbar_s_glass_ends_where_the_page_begins() {
        for height in [51.875, 52.0] {
            let Glass { blur, opaque } = regions_top(height);
            assert_eq!((blur[0].height, opaque[0].y), (52.0, 52.0));
            assert!(blur[0].width >= 16384.0 && opaque[0].height >= 16384.0);
        }
    }

    #[test]
    fn a_width_on_a_whole_pixel_is_never_wider() {
        for scale in [1.0, 1.125, 1.2, 1.25, 4.0 / 3.0, 1.5, 1.6, 1.75, 2.0, 2.5] {
            for width in [180.0, 195.8, 215.6, 259.9, 260.0] {
                let w = whole(width, scale);
                assert!(w <= width + 1e-3 && width - w < 1.0 / scale + 1e-3, "{width} at {scale}: {w}");
                assert!(((w * scale) - (w * scale).round()).abs() < 1e-2, "{width} at {scale}: {w}");
            }
        }
        assert_eq!(whole(260.0, 1.6), 260.0);
    }

    #[test]
    fn it_is_declared_as_it_is_drawn() {
        use cosmic::iced::platform_specific::shell::commands::glass::glass;
        let id = window::Id::unique();
        sidebar().opacity = Opacity { active: 0.7, inactive: 1.0 };
        declare(id, 215.6, true);
        assert_eq!(glass(id), Some(regions(215.6)));
        assert_eq!(plate(Color::WHITE, true).a, 0.7);
        // Solid without the focus, and in full screen: nothing is asked for.
        declare(id, 215.6, false);
        assert_eq!((glass(id), plate(Color::WHITE, false).a), (None, 1.0));
        set_fullscreen(true);
        declare(id, 215.6, true);
        assert_eq!((glass(id), plate(Color::WHITE, true).a), (None, 1.0));
        set_fullscreen(false);
        declare(id, 215.6, true);
        assert!(glass(id).is_some());
        sidebar().opacity = Opacity::SOLID;
    }
}
