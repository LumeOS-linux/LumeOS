// SPDX-License-Identifier: GPL-3.0-or-later
//! The window says by its title that a secret is on it: a Wi-Fi password shown, the pairing code.
//!
//! Lume Dive photographs the screen, and leaves out a window called [`PRIVATE`]. So no frame with
//! the secret may be on the screen under another title: the title goes first and the secret after
//! it, the secret leaves first and the title after it.
//!
//! What keeps the order is iced's `State::synchronize`: after an update it sets the window's title,
//! and only then is the view built and drawn, so title and frame go to the compositor in that order
//! on one connection. [`Event::Titled`] confirms nothing: it is one more turn of that loop. Nor does
//! [`Event::Frame`] say that a frame was presented, only that one is being drawn; until they come (a
//! window nobody sees) the secret stays out, or the title private.

/// Lume Dive looks for these words: they change there too, or not at all.
pub const PRIVATE: &str = "Settings (private)";
pub const PLAIN: &str = "Settings";

/// Frames drawn since the secret left, before the title does. The first may have been on its way.
const FRAMES_AFTER: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The plain title was asked for.
    Unnaming,
    Plain,
    /// The private title was asked for.
    Naming,
    /// It was set, and a frame after it is to come.
    Named,
    /// The secret may be drawn.
    Shown,
    /// It is no longer drawn; this many frames until the title goes too.
    Leaving(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Something in the window changed.
    Changed,
    /// The loop went round once since the title was asked for: `synchronize` has set it.
    Titled,
    /// The window is being drawn; told before the frame is presented, and also if that fails.
    Frame,
}

#[derive(Debug)]
pub struct Title(Stage);

impl Default for Title {
    /// A window just opened, whose plain title was asked for.
    fn default() -> Self {
        Title(Stage::Unnaming)
    }
}

impl Title {
    /// `wanted`: whether there is a secret to show. The title to set, if any; its [`Event::Titled`]
    /// must come back.
    #[must_use]
    pub fn next(&mut self, event: Event, wanted: bool) -> Option<&'static str> {
        let (stage, title) = match (self.0, event, wanted) {
            (Stage::Unnaming, Event::Titled, true) => (Stage::Naming, Some(PRIVATE)),
            (Stage::Unnaming, Event::Titled, false) => (Stage::Plain, None),
            (Stage::Plain, _, true) => (Stage::Naming, Some(PRIVATE)),
            (Stage::Naming, Event::Titled, _) => (Stage::Named, None),
            // Gone before it was ever drawn.
            (Stage::Named, _, false) => (Stage::Unnaming, Some(PLAIN)),
            (Stage::Named, Event::Frame, true) => (Stage::Shown, None),
            (Stage::Shown, _, false) => (Stage::Leaving(FRAMES_AFTER), None),
            (Stage::Leaving(_), _, true) => (Stage::Shown, None),
            (Stage::Leaving(1), Event::Frame, false) => (Stage::Unnaming, Some(PLAIN)),
            (Stage::Leaving(n), Event::Frame, false) => (Stage::Leaving(n - 1), None),
            (stage, ..) => (stage, None),
        };
        self.0 = stage;
        title
    }

    /// Whether the secret may be in what is drawn from now on.
    pub fn shows(&self) -> bool {
        self.0 == Stage::Shown
    }

    pub fn waits_for_a_frame(&self) -> bool {
        matches!(self.0, Stage::Named | Stage::Leaving(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lume Dive has the same words on its side.
    #[test]
    fn the_words_are_the_ones_lume_dive_looks_for() {
        assert_eq!(PRIVATE, "Settings (private)");
        assert_eq!(PLAIN, "Settings");
    }

    /// Every order of events: a secret is never drawn, nor may still be on the screen, under a
    /// title that is not, or may not be, the private one.
    #[test]
    fn no_order_of_events_puts_a_secret_under_the_plain_title() {
        const DEPTH: u32 = 9;
        for path in 0..6u32.pow(DEPTH) {
            let mut title = Title::default();
            // Asked for and not yet set; the window's; whether the secret is on the screen.
            let (mut asked, mut set, mut on_screen) = (Some(PLAIN), "", false);
            let mut code = path;
            for _ in 0..DEPTH {
                let (event, wanted) = ([Event::Changed, Event::Titled, Event::Frame][code as usize % 3], code / 3 % 2 == 1);
                code /= 6;
                match event {
                    Event::Titled => match asked.take() {
                        Some(t) => set = t,
                        None => continue,
                    },
                    // Drawn as it was before this event is known.
                    Event::Frame => on_screen = title.shows(),
                    Event::Changed => {}
                }
                assert!(!on_screen || set == PRIVATE, "{path}: on the screen under {set:?}");
                if let Some(t) = title.next(event, wanted) {
                    assert!(asked.is_none(), "{path}: two titles on their way");
                    asked = Some(t);
                    assert!(t == PRIVATE || !on_screen, "{path}: the title goes with the secret there");
                }
                assert!(!title.shows() || (set == PRIVATE && asked.is_none()), "{path}: drawn too soon");
                assert!(!title.shows() || wanted || event == Event::Titled, "{path}: still drawn");
            }
        }
    }

    #[test]
    fn it_comes_and_goes() {
        let mut title = Title::default();
        assert_eq!(title.next(Event::Titled, false), None);
        assert_eq!(title.next(Event::Changed, true), Some(PRIVATE));
        assert_eq!(title.next(Event::Frame, true), None);
        assert!(!title.shows());
        assert_eq!(title.next(Event::Titled, true), None);
        assert!(!title.shows() && title.waits_for_a_frame());
        assert_eq!(title.next(Event::Frame, true), None);
        assert!(title.shows() && !title.waits_for_a_frame());

        assert_eq!(title.next(Event::Changed, false), None);
        assert!(!title.shows() && title.waits_for_a_frame());
        assert_eq!(title.next(Event::Frame, false), None);
        assert_eq!(title.next(Event::Frame, false), Some(PLAIN));
        assert_eq!(title.next(Event::Titled, false), None);
        assert!(!title.waits_for_a_frame());
    }
}
