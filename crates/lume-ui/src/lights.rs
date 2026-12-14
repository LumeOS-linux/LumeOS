//! The window's traffic lights, drawn by the app (F7's, from Files): close,
//! minimize and zoom as macOS Tahoe has them, 14 across and 23 apart, the
//! first one's centre 26 × 26 from the window's corner. For a window whose
//! class has `hyprbars:no_bar`: hyprbars draws nothing there, so the app
//! does. Today that is Files only (the owner's choice; COMUM): any other
//! app keeps them behind an option that is off until he decides, hyprbars'
//! lights otherwise. In a [`crate::unified_toolbar`] they go in
//! `Toolbar::lights_view`.
//!
//! Glyphs (×, −, the zoom's arrows: SF Symbols) show on all three while the
//! pointer is over the group; an inactive window's lights are grey until
//! hovered. The app keeps a [`State`], feeds it [`Event`]s (the view's, and
//! its window's focus from [`focus`]) and answers the light pressed:
//!
//! ```ignore
//! Message::Lights(e) => match self.lights.update(e) {
//!     Some(Light::Close) => return cosmic::iced::window::close(id),
//!     Some(Light::Minimize) => lights::minimize(),
//!     Some(Light::Zoom) => lights::zoom(),
//!     None => {}
//! },
//! // subscription: lights::focus().map(|f| Message::Lights(lights::Event::Focus(f)))
//! ```
//!
//! Minimize is Super+M's (`minimize-active.sh`): the window to
//! `special:min<its desktop>`. Zoom is Hyprland's `fullscreen` mode 1, the
//! maximized state, toggled. Both act on the active window, and only when
//! it is this process's (its light was just pressed, but the focus may have
//! moved since): one request over Hyprland's socket, on a thread of its own.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

use cosmic::iced::{Alignment, Background, Border, Color, Length, Subscription};
use cosmic::{Element, widget};

use crate::tokens::lights as t;
// The sizes, in `tokens::lights` (and there, every other value drawn here).
pub use t::{CENTRE, PITCH, SIZE};
/// The first light's left edge, from the window's edge.
pub const LEFT: f32 = CENTRE - SIZE / 2.0;
use t::{GLYPH, GLYPH_ALPHA};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    Close,
    Minimize,
    Zoom,
}

impl Light {
    pub const ALL: [Light; 3] = [Light::Close, Light::Minimize, Light::Zoom];

    /// The light's colour (AppKit's).
    pub fn color(self) -> Color {
        match self {
            Light::Close => t::CLOSE,
            Light::Minimize => t::MINIMIZE,
            Light::Zoom => t::ZOOM,
        }
    }

    fn symbol(self) -> crate::symbol::Symbol {
        use crate::symbol::sym;
        match self {
            Light::Close => sym::XMARK,
            Light::Minimize => sym::MINUS,
            Light::Zoom => sym::ARROW_UP_LEFT_AND_ARROW_DOWN_RIGHT,
        }
    }
}

/// An inactive window's lights.
pub fn grey(dark: bool) -> Color {
    if dark { t::GREY_DARK } else { t::GREY_LIGHT }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The pointer entered (true) or left the group.
    Hover(bool),
    /// The window gained (true) or lost the keyboard focus.
    Focus(bool),
    Press(Light),
}

/// What the lights show: the window's focus and the pointer over them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub active: bool,
    pub hovered: bool,
}

impl Default for State {
    fn default() -> Self {
        State { active: true, hovered: false }
    }
}

impl State {
    /// Takes an event in; the light pressed, for the app to act on.
    pub fn update(&mut self, event: Event) -> Option<Light> {
        match event {
            Event::Hover(h) => self.hovered = h,
            Event::Focus(f) => {
                self.active = f;
                // Leaving the window, the pointer left the lights too.
                if !f {
                    self.hovered = false;
                }
            }
            Event::Press(light) => return Some(light),
        }
        None
    }

    fn fill(self, light: Light, dark: bool) -> Color {
        if self.active || self.hovered { light.color() } else { grey(dark) }
    }
}

/// The window's focus, from iced's window events.
pub fn focus() -> Subscription<bool> {
    use cosmic::iced::{event, window};
    event::listen_with(|e, _, _| match e {
        cosmic::iced::Event::Window(window::Event::Focused) => Some(true),
        cosmic::iced::Event::Window(window::Event::Unfocused) => Some(false),
        _ => None,
    })
}

/// The three lights, sized to their row (place them `LEFT` from the
/// window's edge, their centre `CENTRE` from its top).
pub fn view<'a, M: Clone + 'a>(state: State, dark: bool, on: impl Fn(Event) -> M + 'a) -> Element<'a, M> {
    let edge = Color { a: t::EDGE, ..Color::BLACK };
    let lights: Vec<Element<'a, M>> = Light::ALL
        .iter()
        .map(|&light| {
            let fill = state.fill(light, dark);
            let glyph: Element<'a, M> = if state.hovered {
                crate::symbol::symbol(light.symbol(), GLYPH, cosmic::iced::font::Weight::Bold)
                    .class(cosmic::style::Text::Color(Color { a: GLYPH_ALPHA, ..Color::BLACK }))
                    .into()
            } else {
                widget::Space::new().into()
            };
            let dot = widget::container(glyph).center(SIZE).class(cosmic::style::Container::Custom(Box::new(
                move |_| cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(fill)),
                    border: Border { radius: (SIZE / 2.0).into(), width: t::EDGE_W, color: edge },
                    ..Default::default()
                },
            )));
            widget::mouse_area(dot).on_press(on(Event::Press(light))).into()
        })
        .collect();
    let row = widget::row::with_children(lights).spacing(PITCH - SIZE).align_y(Alignment::Center);
    widget::mouse_area(widget::container(row).width(Length::Shrink))
        .on_enter(on(Event::Hover(true)))
        .on_exit(on(Event::Hover(false)))
        .into()
}

/// Super+M's minimize: runs `MinimizeWindow` (Genie GPU animation via `lume-winanim`
/// when available, else silent move to `special:min<its desktop>`).
pub fn minimize() {
    on_own_window(|w| {
        w.desktop.map(|ws| {
            format!(
                "function() if MinimizeWindow then MinimizeWindow() else hl.dispatch(hl.dsp.window.move({{workspace='special:min{ws}', follow=false}})) end end"
            )
        })
    });
}

/// The zoom light: Elastic maximize (`MaximizeToggle`) when defined, else Hyprland's maximized toggle.
pub fn zoom() {
    on_own_window(|_| {
        Some(
            "function() if MaximizeToggle then MaximizeToggle() else hl.dispatch(hl.dsp.window.fullscreen({ mode = 1 })) end end".into(),
        )
    });
}

/// The window-menu chevron (matching hyprbars' `⌄` button): opens `lume-bar`'s
/// WindowMenu under the pointer for this window.
pub fn window_menu() {
    on_own_window(|_| Some(r#"hl.dsp.global("lume:window-menu")"#.into()));
}

/// Top-right window-menu chevron (`⌄`) for native-header apps (`hyprbars:no_bar`),
/// matching the hyprbars chevron's color and opening the same WindowMenu.
pub fn window_menu_button<'a, M: Clone + 'a>(dark: bool, on_press: M) -> Element<'a, M> {
    let rest_fg = if dark { Color::from_rgb8(0xc7, 0xc7, 0xcc) } else { Color::from_rgb8(0x6e, 0x6e, 0x73) };
    let hover_fg = if dark { Color::WHITE } else { Color::from_rgb8(0x1d, 0x1d, 0x1f) };
    let hover_bg = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.10)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.07)
    };
    let pressed_bg = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.16)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.12)
    };
    let glyph = crate::symbol::symbol(crate::symbol::sym::CHEVRON_DOWN, 8.5, cosmic::iced::font::Weight::Medium);
    let content = widget::container(glyph)
        .width(20)
        .height(20)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);
    widget::button::custom(content)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.text_color = Some(rest_fg);
                s.icon_color = Some(rest_fg);
                s.border_radius = 6.0.into();
                s
            }),
            disabled: Box::new(move |_| {
                let mut s = widget::button::Style::new();
                s.text_color = Some(rest_fg);
                s.icon_color = Some(rest_fg);
                s
            }),
            hovered: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(hover_bg));
                s.text_color = Some(hover_fg);
                s.icon_color = Some(hover_fg);
                s.border_radius = 6.0.into();
                s
            }),
            pressed: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(pressed_bg));
                s.text_color = Some(hover_fg);
                s.icon_color = Some(hover_fg);
                s.border_radius = 6.0.into();
                s
            }),
        })
        .on_press(on_press)
        .into()
}

/// The active window, as `activewindow` gives it.
#[derive(Debug, PartialEq, Eq)]
struct Active {
    pid: Option<u32>,
    /// Its desktop; none in a special workspace (a negative id).
    desktop: Option<i32>,
}

fn field<'s>(answer: &'s str, key: &str) -> Option<&'s str> {
    answer.lines().map(str::trim).find_map(|l| l.strip_prefix(key)?.strip_prefix(':')).map(str::trim)
}

fn parse_active(answer: &str) -> Active {
    let pid = field(answer, "pid").and_then(|v| v.parse().ok());
    let desktop = field(answer, "workspace")
        .and_then(|v| v.split_whitespace().next()?.parse::<i32>().ok())
        .filter(|&id| id >= 1);
    Active { pid, desktop }
}

/// `dispatch` what `what` makes of the active window, if it is ours.
fn on_own_window(what: impl FnOnce(&Active) -> Option<String> + Send + 'static) {
    std::thread::spawn(move || {
        let active = match hypr("activewindow") {
            Ok(a) => parse_active(&a),
            Err(err) => return log::warn!("hyprland: {err}"),
        };
        if active.pid != Some(std::process::id()) {
            return log::info!("lights: the active window is not this app's; nothing done");
        }
        if let Some(expr) = what(&active)
            && let Err(err) = hypr(&format!("dispatch {expr}"))
        {
            log::warn!("hyprland dispatch failed: {err}");
        }
    });
}

/// One request over Hyprland's socket, and its answer.
fn hypr(req: &str) -> std::io::Result<String> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default();
    let mut s = UnixStream::connect(format!("{runtime}/hypr/{sig}/.socket.sock"))?;
    s.write_all(req.as_bytes())?;
    let mut out = String::new();
    s.read_to_string(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_active_window_is_read_off_activewindow() {
        let a = "Window 55d1c0 -> Files:\n\tmapped: 1\n\tworkspace: 3 (3)\n\tfloating: 0\n\tpid: 4242\n\txwayland: 0\n";
        assert_eq!(parse_active(a), Active { pid: Some(4242), desktop: Some(3) });
        let special = "Window 1 -> x:\n\tworkspace: -98 (special:min3)\n\tpid: 7\n";
        assert_eq!(parse_active(special), Active { pid: Some(7), desktop: None });
        assert_eq!(parse_active("Invalid"), Active { pid: None, desktop: None });
    }

    #[test]
    fn grey_when_inactive_until_hovered() {
        let mut s = State::default();
        assert_eq!(s.fill(Light::Close, false), Light::Close.color());
        assert_eq!(s.update(Event::Hover(true)), None);
        assert_eq!(s.update(Event::Focus(false)), None);
        assert!(!s.hovered, "leaving the window, the hover goes too");
        assert_eq!(s.fill(Light::Zoom, true), grey(true));
        s.update(Event::Hover(true));
        assert_eq!(s.fill(Light::Zoom, true), Light::Zoom.color());
        assert_eq!(s.update(Event::Press(Light::Minimize)), Some(Light::Minimize));
    }

    #[test]
    fn the_lights_sit_where_hyprbars_put_them() {
        assert_eq!(LEFT, 19.0);
        assert_eq!(LEFT + 2.0 * PITCH + SIZE, crate::unified::LIGHTS_END);
    }
}
