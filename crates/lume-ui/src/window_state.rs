//! The window's state as the compositor tells it (each xdg_toplevel
//! configure): full screen, maximized. An app's own idea of it follows this
//! and never leads: the app asks ([`Mode::fullscreen_request`]) and the
//! answer comes back here, whoever asked (the app, the window menu's `⌄`,
//! Super+F), so the two never part.

use cosmic::cctk::sctk::reexports::csd_frame::WindowState;
use cosmic::iced::{Subscription, event, window};

/// What the compositor last said of the window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    pub fullscreen: bool,
    pub maximized: bool,
}

impl Mode {
    pub fn from_state(state: WindowState) -> Mode {
        Mode {
            fullscreen: state.contains(WindowState::FULLSCREEN),
            maximized: state.contains(WindowState::MAXIMIZED),
        }
    }

    /// What to ask the compositor for to have full screen `on`, if the
    /// window is not that already.
    pub fn fullscreen_request(self, on: bool) -> Option<window::Mode> {
        (self.fullscreen != on).then_some(if on { window::Mode::Fullscreen } else { window::Mode::Windowed })
    }
}

/// The window's state, on every configure (single-window apps).
pub fn subscription() -> Subscription<Mode> {
    use cosmic::iced::event::{PlatformSpecific, wayland};
    event::listen_with(|e, _, _| match e {
        cosmic::iced::Event::PlatformSpecific(PlatformSpecific::Wayland(wayland::Event::Window(
            wayland::WindowEvent::WindowState(state),
        ))) => Some(Mode::from_state(state)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compositor_says_full_screen_whoever_asked() {
        let m = Mode::from_state(WindowState::FULLSCREEN | WindowState::ACTIVATED);
        assert!(m.fullscreen && !m.maximized);
        let m = Mode::from_state(WindowState::MAXIMIZED | WindowState::ACTIVATED);
        assert!(!m.fullscreen && m.maximized);
        assert_eq!(Mode::from_state(WindowState::ACTIVATED), Mode::default());
    }

    #[test]
    fn one_request_leaves_a_full_screen_the_compositor_entered() {
        // Super+F or the window menu: the app never asked, the state says so.
        let m = Mode::from_state(WindowState::FULLSCREEN);
        // Esc (leave) and F11 (toggle) ask for windowed the first time.
        assert_eq!(m.fullscreen_request(false), Some(window::Mode::Windowed));
        assert_eq!(m.fullscreen_request(!m.fullscreen), Some(window::Mode::Windowed));
        // Already windowed: Esc asks for nothing.
        assert_eq!(Mode::default().fullscreen_request(false), None);
        assert_eq!(Mode::default().fullscreen_request(true), Some(window::Mode::Fullscreen));
    }
}
