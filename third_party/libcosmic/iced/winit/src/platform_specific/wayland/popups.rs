//! lume: which popups are open, of which window, and where.

use iced_runtime::core::{Rectangle, window};

/// One that is open.
// Where it is matters only to who reads the window.
#[cfg_attr(not(feature = "a11y"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Popup {
    pub id: window::Id,
    /// The window at the bottom of them all.
    pub toplevel: window::Id,
    /// The popup it was opened from, if it was from one.
    pub of: Option<window::Id>,
    /// It has the pointer and the keyboard, or is of one that has.
    pub holds: bool,
    /// Its corner, from its parent's, where the compositor last put it.
    pub at: Option<(i32, i32)>,
    /// The rectangle of its parent it hangs from.
    pub anchor: Rectangle<i32>,
    /// It drew itself since it was last put anywhere.
    pub is_drawn: bool,
    /// It left the screen (its opacity goes to 0), and is not closed yet.
    pub is_gone: bool,
}

/// All of them, from the first to open, by their surface.
#[derive(Debug)]
pub(crate) struct Popups<K> {
    open: Vec<(K, Popup)>,
    /// Windows with one that opened, closed or moved, till they are taken.
    changed: Vec<window::Id>,
}

impl<K> Default for Popups<K> {
    fn default() -> Self {
        Self {
            open: Vec::new(),
            changed: Vec::new(),
        }
    }
}

impl<K: PartialEq> Popups<K> {
    pub fn opened(
        &mut self,
        surface: K,
        id: window::Id,
        parent: (&K, window::Id),
        grab: bool,
        anchor: Rectangle<i32>,
    ) {
        self.closed(&surface);
        // One opened from another is of what that one is, and holds as it does.
        let from = self.open.iter().find(|(k, _)| k == parent.0);
        let popup = Popup {
            id,
            toplevel: from.map_or(parent.1, |(_, p)| p.toplevel),
            of: from.map(|(_, p)| p.id),
            holds: grab || from.is_some_and(|(_, p)| p.holds),
            at: None,
            anchor,
            is_drawn: false,
            is_gone: false,
        };
        self.changed.push(popup.toplevel);
        self.open.push((surface, popup));
    }

    pub fn put(&mut self, surface: &K, at: (i32, i32)) {
        self.change(surface, |p| {
            p.at = Some(at);
            p.is_drawn = false;
        });
    }

    pub fn anchored(&mut self, surface: &K, anchor: Rectangle<i32>) {
        self.change(surface, |p| p.anchor = anchor);
    }

    fn change(&mut self, surface: &K, how: impl FnOnce(&mut Popup)) {
        if let Some((_, p)) = self.open.iter_mut().find(|(k, _)| k == surface) {
            how(p);
            self.changed.push(p.toplevel);
        }
    }

    pub fn closed(&mut self, surface: &K) {
        if let Some(i) = self.open.iter().position(|(k, _)| k == surface) {
            self.changed.push(self.open.remove(i).1.toplevel);
        }
    }

    /// Whether the window has one that holds the pointer and the keyboard.
    pub fn is_held(&self, toplevel: window::Id) -> bool {
        self.of(toplevel).any(|p| p.holds)
    }

    pub fn of(&self, toplevel: window::Id) -> impl Iterator<Item = &Popup> {
        self.open
            .iter()
            .map(|(_, p)| p)
            .filter(move |p| p.toplevel == toplevel)
    }

    /// Those there are for who reads the window, with the ones that left as
    /// `is_gone` says. One of these that holds nothing is not there for
    /// anybody; one that does still has the click, and nothing to show.
    #[cfg(any(feature = "a11y", test))]
    pub fn there(
        &self,
        toplevel: window::Id,
        is_gone: impl Fn(window::Id) -> bool,
    ) -> Vec<Popup> {
        self.of(toplevel)
            .map(|p| Popup {
                is_gone: is_gone(p.id),
                ..*p
            })
            .filter(|p| p.holds || !p.is_gone)
            .collect()
    }

    /// It sets out for somewhere, or to leave.
    pub fn sets_out(&mut self, id: window::Id) {
        if let Some((_, p)) = self.open.iter().find(|(_, p)| p.id == id) {
            self.changed.push(p.toplevel);
        }
    }

    #[cfg(any(feature = "a11y", test))]
    pub fn get(&self, id: window::Id) -> Option<&Popup> {
        self.open.iter().map(|(_, p)| p).find(|p| p.id == id)
    }

    /// The window drew itself. If it is one of these, that is news of the
    /// window it is of.
    #[cfg(any(feature = "a11y", test))]
    pub fn drew(&mut self, id: window::Id) {
        if let Some((_, p)) = self.open.iter_mut().find(|(_, p)| p.id == id) {
            // Before it was put anywhere it drew for nobody.
            p.is_drawn = p.at.is_some();
            self.changed.push(p.toplevel);
        }
    }

    pub fn take_changed(&mut self) -> Vec<window::Id> {
        std::mem::take(&mut self.changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: Rectangle<i32> = Rectangle {
        x: 0,
        y: 0,
        width: 10,
        height: 10,
    };

    #[test]
    fn one_opened_from_another_is_of_the_same_window_and_holds_with_it() {
        let [w, a, b, tip] = std::array::from_fn(|_| window::Id::unique());
        let mut popups = Popups::default();
        popups.opened(1, a, (&0, w), true, AT);
        popups.opened(2, b, (&1, a), false, AT);
        popups.opened(3, tip, (&0, w), false, AT);
        let of: Vec<_> = popups.of(w).map(|p| (p.id, p.of, p.holds)).collect();
        assert_eq!(
            of,
            [(a, None, true), (b, Some(a), true), (tip, None, false)]
        );
        assert!(popups.is_held(w) && !popups.is_held(a));
        popups.closed(&2);
        popups.closed(&1);
        assert!(!popups.is_held(w));
        assert_eq!(popups.of(w).count(), 1);
    }

    #[test]
    fn one_that_left_and_has_the_click_is_still_counted_and_a_tip_is_not() {
        let [w, menu, tip] = std::array::from_fn(|_| window::Id::unique());
        let mut popups = Popups::default();
        popups.opened(1, menu, (&0, w), true, AT);
        popups.opened(2, tip, (&0, w), false, AT);
        let there = |popups: &Popups<i32>, gone: &[window::Id]| {
            let all = popups.there(w, |id| gone.contains(&id));
            all.iter().map(|p| (p.id, p.is_gone)).collect::<Vec<_>>()
        };
        assert_eq!(there(&popups, &[]), [(menu, false), (tip, false)]);
        assert_eq!(there(&popups, &[menu, tip]), [(menu, true)]);
        let _ = popups.take_changed();
        popups.sets_out(menu);
        popups.sets_out(w);
        assert_eq!(popups.take_changed(), [w]);
    }

    #[test]
    fn it_is_there_once_it_is_put_and_drawn_and_each_step_is_news() {
        let [w, a] = std::array::from_fn(|_| window::Id::unique());
        let mut popups = Popups::default();
        let is_drawn = |popups: &Popups<i32>| popups.get(a).unwrap().is_drawn;
        popups.opened(1, a, (&0, w), true, AT);
        assert_eq!(popups.take_changed(), [w]);
        popups.drew(a);
        assert!(!is_drawn(&popups), "nobody said where");
        popups.put(&1, (5, 6));
        assert!(!is_drawn(&popups));
        popups.drew(a);
        assert!(is_drawn(&popups));
        assert_eq!(popups.take_changed(), [w, w, w]);
        // Moved: not there until it draws itself again.
        popups.put(&1, (7, 8));
        assert!(!is_drawn(&popups));
        assert_eq!(popups.get(a).unwrap().at, Some((7, 8)));
        popups.drew(w);
        assert_eq!(popups.take_changed(), [w], "the window is none of them");
        popups.closed(&1);
        popups.closed(&1);
        assert_eq!(popups.take_changed(), [w]);
    }
}
