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
//! In `nevoa` the bar along the top (`shell::window`) is of the same glass, one
//! sheet with the sidebar: [`declare`] has both, [`declare_bar`] the bar of a
//! window without one, and [`sheet`] is what either is drawn on, once. Where
//! nothing is chosen it is as clear as the popups are.
//!
//! One sidebar per process. The app's `view` draws it ([`plate`]) and declares
//! it ([`declare`]) from the same state, so the compositor has the blur and the
//! opaque part in the very commit of the frame that draws them.

use std::cell::Cell;
use std::sync::{Mutex, PoisonError};

use cosmic::iced::platform_specific::shell::commands::glass::{Glass, set_glass};
use cosmic::iced::{Color, Event, Rectangle, event, window};
use serde_json::Value;

use crate::palette::Palette;
use crate::tokens;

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
        let set = tokens::now();
        Self::chosen(get, app_id, if set.nevoa() { set.popup_glass.opacity } else { 1.0 })
    }

    /// `factory`: how opaque it is until the user says.
    fn chosen<'a>(get: impl Fn(&str) -> Option<&'a Value>, app_id: &str, factory: f32) -> Self {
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
        // 100 % is a choice too: only what is not said is the factory's.
        let part = |key: &str| read(of.and_then(|o| o.get(key))).unwrap_or(factory);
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
    /// In `nevoa`, there is glass declared, for a window focused or not.
    bar: Option<bool>,
    /// How wide the sidebar declared is, under the window's bar too.
    beside: f32,
}

static SIDEBAR: Mutex<Sidebar> = Mutex::new(Sidebar { app_id: None, opacity: Opacity::SOLID, fullscreen: false, bar: None, beside: 0.0 });

/// Held by each test that declares one, or draws a bar over what is declared.
#[cfg(test)]
pub(crate) static DECLARING: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

/// Tells the compositor of the sidebar, `width` wide, with the next frame; in
/// `nevoa`, the window's bar too, which it goes under. From the `view` that
/// draws it, before the bar is made.
pub fn declare(id: window::Id, width: f32, focused: bool) {
    if tokens::now().nevoa() {
        let mut sidebar = sidebar();
        (sidebar.bar, sidebar.beside) = (Some(focused), width);
    }
    set_glass(id, (alpha(focused) < 1.0).then(|| regions(width)));
}

/// The same of a window with a bar (`shell::window`) and no sidebar, or with it
/// closed: the bar is of the page, and no glass is asked for. In `hoje`,
/// nothing.
pub fn declare_bar(id: window::Id, _focused: bool) {
    if tokens::now().nevoa() {
        let mut sidebar = sidebar();
        (sidebar.bar, sidebar.beside) = (None, 0.0);
        drop(sidebar);
        set_glass(id, None);
    }
}

/// A sidebar `width` wide in a window with no glass, as a dialog's: only its
/// bar is told of it. In `hoje`, nothing.
pub fn declare_solid(width: f32) {
    if tokens::now().nevoa() {
        let mut sidebar = sidebar();
        (sidebar.bar, sidebar.beside) = (None, width);
    }
}

/// For a window that is all glass, and tells the compositor of it by itself:
/// what is drawn on it is as clear. In `hoje`, nothing.
pub fn declare_whole(focused: bool) {
    if tokens::now().nevoa() {
        let mut sidebar = sidebar();
        (sidebar.bar, sidebar.beside) = (Some(focused), 0.0);
    }
}

/// How wide the sidebar under the window's bar is; 0 without one.
pub(crate) fn beside() -> f32 {
    sidebar().beside
}

/// In `nevoa`, what the sidebar is drawn on: its own tone, or its gray, as
/// clear as they are now; solid where the glass is not, or was not declared.
/// One layer of it under each: two would be darker.
pub fn sheet(palette: &Palette, focused: bool) -> Color {
    let (declared, side) = {
        let sidebar = sidebar();
        (sidebar.bar.is_some(), sidebar.beside > 0.0)
    };
    let opacity = if declared { alpha(focused) } else { 1.0 };
    if opacity >= 1.0 {
        return if side { palette.window.side } else { palette.sheet.solid };
    }
    if side {
        return Color { a: opacity, ..palette.window.side_glass };
    }
    // A window that is all glass is of the sheets'.
    let gray = tokens::now().popup_glass.gray.get(palette.dark) / 255.0;
    Color { r: gray, g: gray, b: gray, a: opacity }
}

/// [`sheet`] of the window as it was last declared.
pub(crate) fn sheet_declared(palette: &Palette) -> Color {
    let focused = sidebar().bar.unwrap_or(true);
    sheet(palette, focused)
}

/// The palette to write with on the window's side, as clear as it is now, and
/// on the bar over it; it reads on the rest of the bar too, which is of the
/// page. What `shell::side` and `shell::window` draw takes it by itself; an
/// app's own words there, and a `shell::field`, are given it.
/// `palette` itself with no sidebar, and in `hoje`.
///
/// For what is written there and nothing else: its `card.bg` is the glass's, and
/// a menu, a sheet or a page made with it would show what is under them.
pub fn on_glass(palette: &Palette) -> Palette {
    over_glass(palette, sheet_declared(palette))
}

/// [`on_glass`], where the glass is `tint`: to measure at an opacity given.
/// What is drawn takes [`on_glass`], which knows how clear it is now.
pub fn over_glass(palette: &Palette, tint: Color) -> Palette {
    // Every row of a side asks for the same one.
    thread_local!(static LAST: Cell<Option<(Palette, Color, Palette)>> = const { Cell::new(None) });
    if !palette.nevoa || (tint.a >= 1.0 && tint == palette.sheet.solid) {
        return *palette;
    }
    if let Some((.., made)) = LAST.get().filter(|(of, on, _)| of == palette && *on == tint) {
        return made;
    }
    let made = palette.on_window(tint);
    LAST.set(Some((*palette, tint, made)));
    made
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
/// window does: past it there is nothing. In `nevoa` the sidebar ends on the
/// nearest whole pixel, which may be past `width`: it is glass all the same,
/// and the page over the rest of it is solid.
fn regions(width: f32) -> Glass {
    let width = width.ceil() + if tokens::now().nevoa() { 1.0 } else { 0.0 };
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
        Opacity::chosen(|key| settings.get(key), FILES, 1.0)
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
    fn in_nevoa_it_is_the_sheet_s_until_the_user_says() {
        let of = |settings: Value| Opacity::chosen(|key| settings.get(key), FILES, 0.86);
        let sheet = Opacity { active: 0.86, inactive: 0.86 };
        let every = json!({"activeOpacity": 1, "inactiveOpacity": 1});
        assert_eq!(of(json!({})), sheet);
        assert_eq!(of(json!({"hypr_decorations": {"rounding": 17}})), sheet);
        assert_eq!(of(json!({"hypr_decorations": every})), Opacity::SOLID, "100 % is what it says");
        assert_eq!(of(json!({"hypr_decorations": {"activeOpacity": 0.9}})), Opacity { active: 0.9, inactive: 0.86 });
        let solid = json!([{"class": FILES, "active": 1, "inactive": 1}]);
        assert_eq!(of(json!({"hypr_decorations": every, "opacity_exceptions": solid})), Opacity::SOLID);
        assert_eq!(of(json!({"blur_enabled": false})), Opacity::SOLID);
    }

    /// Solid, and at the 70 % that is the windows' over white paper: never of
    /// the page. What is laid over it is still of the sheets'.
    #[test]
    fn the_sidebar_is_told_from_the_page() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for (dark, side, page, gray) in [(false, [0xF1; 3], [0xFF; 3], 235.0), (true, [0x23, 0x24, 0x28], [0x1B, 0x1C, 0x20], 42.0)] {
            let p = Palette::of(&set, dark, Color::BLACK, 1.0, false);
            let of = |[r, g, b]: [u8; 3]| Color::from_rgb8(r, g, b);
            assert_eq!((p.window.side, p.window.page, p.sheet.solid), (of(side), of(page), of(page)), "dark {dark}");
            assert_eq!(set.window.side_gray.get(dark), gray);
        }
    }

    /// In the four opacities it was asked for, on the worst there is behind it:
    /// white under a dark window, black under a light one.
    #[test]
    fn what_is_written_on_the_window_s_glass_reads() {
        use crate::palette::{READS, SEEN, contrast, over};
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        let own = |dark: bool| tokens::color(lume_tokens::Color::parse(if dark { "#ABB1FF" } else { "#4149BE" }).unwrap());
        let blue = tokens::color(lume_tokens::Color::parse("#006ECE").unwrap());
        for dark in [true, false] {
            for (accent, percent) in [own(dark), blue].into_iter().flat_map(|a| [100.0_f32, 86.0, 70.0, 50.0].map(|o| (a, o))) {
                let was = Palette::of(&set, dark, accent, 1.0, true);
                let gray = set.window.side_gray.get(dark) / 255.0;
                let tint = if percent >= 100.0 { was.window.side } else { Color { r: gray, g: gray, b: gray, a: percent / 100.0 } };
                let p = over_glass(&was, tint);
                assert_eq!(over_glass(&p, tint), p, "twice is once");
                let whole = if percent < 100.0 && dark { Color::WHITE } else { was.fg };
                assert_eq!((p.fg, p.accent), (whole, was.accent));
                assert!(p.control.row_on.a > p.control.row_lit.a, "dark {dark} {percent} %");
                if !dark || percent >= 100.0 {
                    assert_eq!(p.control.row_lit, p.control.fill);
                }
                if percent == 70.0 {
                    // On paper that is almost black the row chosen is told from
                    // the side, and from one that is only pointed at.
                    let near = over(Color::from_rgb8(20, 20, 20), tint, tint.a);
                    let from = |plate: Color| (over(near, plate, plate.a).r - near.r).abs() * 255.0;
                    let (chosen, pointed) = (from(p.control.row_on), from(p.control.row_lit));
                    println!("dark {dark}, chosen {chosen:.1} and pointed {pointed:.1} levels off the side");
                    assert!(!dark || chosen >= 18.0 && (8.0..=12.0).contains(&pointed), "{chosen:.1} and {pointed:.1}");
                }
                let behind = f32::from(u8::from(dark));
                let ground = over(Color { r: behind, g: behind, b: behind, a: 1.0 }, tint, tint.a);
                let on = |plate: Color| over(ground, plate, plate.a);
                let at = |name: &str, ink: Color, under: Color, least: f64| {
                    let (has, whole) = (contrast(ink, under), contrast(p.fg, under));
                    println!("dark {dark} {percent} % {name}: {has:.2} (whole {whole:.2})");
                    // Where the whole ink does not reach, it is the whole ink.
                    assert!(has >= least || (percent <= 50.0 && ink == p.fg), "dark {dark} {percent} % {name}: {has:.2}");
                };
                let c = &p.control;
                at("title", p.fg_subtle, ground, READS);
                at("third ink", c.ink_3, ground, READS);
                at("row", p.fg, ground, READS);
                for (name, plate) in [("chosen", c.top), ("chosen, base", c.base), ("chosen, pointed", c.hover), ("chosen, pressed", c.pressed), ("pointed", c.fill), ("row pointed", c.row_lit), ("row chosen", c.row_on), ("the same, pointed", c.row_on_hover), ("the same, pressed", c.row_on_pressed), ("pressed", c.fill_2), ("dropped on", c.chosen)] {
                    at(name, p.fg, on(plate), READS);
                }
                at("placeholder", p.subtle_on(c.fill), on(c.fill), READS);
                // A row's detail, on the plate of the one chosen.
                for (name, plate) in [("detail of the chosen", c.top), ("the same, base", c.base)] {
                    at(name, p.subtle_on(plate), on(plate), READS);
                }
                at("bar's glyph, pressed", p.fg, on(p.window.pressed), SEEN);
                for (name, ink) in [("danger", p.danger), ("success", p.success), ("warn", p.warn)] {
                    at(name, ink, ground, READS);
                }
                for (name, under) in [("ring", ground), ("ring of the chosen", on(c.top)), ("field's edge", on(c.fill))] {
                    at(name, p.edge_accent(), under, SEEN);
                }
                // Weaker, and still there.
                for (now, then) in [(c.top, was.control.top), (c.fill, was.control.fill), (c.chosen, was.control.chosen)] {
                    assert!(now.a <= then.a && now.a >= then.a * 0.33, "dark {dark} {percent} %");
                }
                // As the drawing is where that reads.
                if percent == 86.0 {
                    assert_eq!((c.top, c.base, c.fill), (was.control.top, was.control.base, was.control.fill), "dark {dark}");
                }
            }
        }
    }

    #[test]
    fn in_hoje_the_glass_changes_no_ink() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"hoje\"\n").unwrap().set;
        let p = Palette::of(&set, true, Color::BLACK, 1.0, true);
        assert_eq!(over_glass(&p, Color { a: 0.5, ..p.sheet.solid }), p);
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
            let past = if tokens::now().nevoa() { 1.0..2.0 } else { 0.0..1.0 };
            assert!(past.contains(&(opaque.x - width)) && opaque.x.fract() == 0.0);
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
    fn all_of_the_sidebar_drawn_is_glass() {
        if !tokens::now().nevoa() {
            return;
        }
        for scale in [1.0, 16.0 / 15.0, 1.25, 4.0 / 3.0, 1.5, 2.0] {
            for width in [71.37, 215.6, 232.0, 248.0] {
                let Glass { blur, opaque } = regions(width);
                let drawn = crate::frame::on_grid(width, scale);
                assert!(blur[0].width >= drawn && opaque[0].x >= drawn, "{width} at {scale}");
            }
        }
    }

    #[test]
    fn it_is_declared_as_it_is_drawn() {
        use cosmic::iced::platform_specific::shell::commands::glass::glass;
        let _alone = DECLARING.lock().unwrap_or_else(PoisonError::into_inner);
        let id = window::Id::unique();
        sidebar().opacity = Opacity { active: 0.7, inactive: 1.0 };
        let p = Palette::new_with_blur(false, Color::BLACK, 1.0, true);
        assert_eq!(sheet(&p, true), p.sheet.solid, "not declared");
        declare(id, 215.6, true);
        if tokens::now().nevoa() {
            let own = tokens::now().window.side_gray.get(p.dark) / 255.0;
            assert_eq!((sheet(&p, true), sheet(&p, false)), (Color { r: own, g: own, b: own, a: 0.7 }, p.window.side));
            assert_eq!(sheet_declared(&p), sheet(&p, true));
        }
        assert_eq!(glass(id), Some(regions(215.6)), "the column alone, from the top to the foot");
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
        if tokens::now().nevoa() {
            assert_eq!(beside(), 215.6);
            // Closed: the bar is the page's from side to side.
            declare_bar(id, true);
            assert_eq!((glass(id), beside(), on_glass(&p)), (None, 0.0, p));
            declare_solid(215.6);
            assert_eq!((glass(id), beside(), sheet(&p, true)), (None, 215.6, p.window.side));
            declare_whole(true);
            let sheets = tokens::now().popup_glass.gray.get(p.dark) / 255.0;
            assert_eq!((beside(), sheet(&p, true)), (0.0, Color { r: sheets, g: sheets, b: sheets, a: 0.7 }));
        }
        sidebar().opacity = Opacity::SOLID;
        sidebar().bar = None;
        sidebar().beside = 0.0;
    }
}
