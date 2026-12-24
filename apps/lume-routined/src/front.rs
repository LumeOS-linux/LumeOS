// SPDX-License-Identifier: GPL-3.0-only
//! The window «in front» (CONTRATO, 7.5): the focused one; with none focused
//! (a menu, the Launchpad, the Control Centre), the last one, while it is still
//! there and not minimized. Opening a menu never takes the gray away.

use lume_wm::{WmState, WmWindow};

use crate::engine::Front;

#[derive(Debug, Default)]
pub struct FrontWatch {
    last: Option<String>,
}

fn front(w: &WmWindow) -> Front {
    Front { window: w.id.clone(), app_id: w.app_id.clone(), title: w.title.clone() }
}

impl FrontWatch {
    pub fn see(&mut self, s: &WmState) -> Option<Front> {
        let focused = s.focused_window.as_ref().and_then(|id| s.windows.iter().find(|w| &w.id == id && !w.minimized));
        let w = focused.or_else(|| {
            let last = self.last.as_ref()?;
            s.windows.iter().find(|w| &w.id == last && !w.minimized)
        });
        self.last = w.map(|w| w.id.clone());
        w.map(front)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(id: &str, title: &str, minimized: bool) -> WmWindow {
        serde_json::from_value(serde_json::json!({"id": id, "app_id": "firefox", "title": title, "minimized": minimized})).unwrap()
    }

    #[test]
    fn with_none_focused_the_last_one_counts_while_it_is_there() {
        let mut f = FrontWatch::default();
        let mut s = WmState { windows: vec![win("1", "a - YouTube", false), win("2", "b", false)], ..Default::default() };
        s.focused_window = Some("1".into());
        assert_eq!(f.see(&s).unwrap().window, "1");
        s.focused_window = None; // a menu opened
        assert_eq!(f.see(&s).unwrap().window, "1", "the last one");
        s.windows[0].title = "c - YouTube".into();
        assert_eq!(f.see(&s).unwrap().title, "c - YouTube", "its title now");
        s.windows[0].minimized = true;
        assert_eq!(f.see(&s), None, "minimized: no longer");
        s.windows[0].minimized = false;
        assert_eq!(f.see(&s), None, "forgotten once gone");
        s.focused_window = Some("2".into());
        assert_eq!(f.see(&s).unwrap().window, "2");
        s.focused_window = None;
        s.windows.remove(1);
        assert_eq!(f.see(&s), None, "closed");
    }
}
