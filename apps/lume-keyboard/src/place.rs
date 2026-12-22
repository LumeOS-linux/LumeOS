// SPDX-License-Identifier: GPL-3.0-only

//! Where the keyboard goes on a screen, and what is remembered of it: its
//! size and its place, for each output
//! (`~/.local/state/lumeos/keyboard.json`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cosmic::iced::{Point, Rectangle, Size};
use lume_keyboard_core::Size as Sizes;
use serde::{Deserialize, Serialize};

/// Never closer to the edge of the screen.
pub const EDGE: f32 = 8.0;
/// From the bottom of the screen and, the compact one, from its right.
const BOTTOM: f32 = 20.0;
const RIGHT: f32 = 68.0;
/// Put on top, it leaves the top bar alone.
const TOP: f32 = 44.0;
/// Between it and the text cursor.
const CLEAR: f32 = 12.0;

/// The keyboard on one output: the card's corner, logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Place {
    #[serde(default)]
    pub expanded: bool,
    pub x: f32,
    pub y: f32,
}

impl Place {
    pub fn size(&self) -> Sizes {
        if self.expanded { Sizes::Expanded } else { Sizes::Compact }
    }

    pub fn of(size: Sizes, at: Point) -> Place {
        Place { expanded: size == Sizes::Expanded, x: at.x, y: at.y }
    }
}

/// The card at `at`.
pub fn card(size: Sizes, at: Point) -> Rectangle {
    Rectangle::new(at, lume_keyboard_core::size(size))
}

/// Whether it fits across the screen.
pub fn fits(size: Sizes, screen: Size) -> bool {
    lume_keyboard_core::size(size).width + 2.0 * EDGE <= screen.width
}

/// The nearest place to `at` that is all on the screen, on whole logical
/// pixels (a surface's margins are).
pub fn on_screen(size: Sizes, at: Point, screen: Size) -> Point {
    let c = lume_keyboard_core::size(size);
    let within = |v: f32, room: f32| v.min(room - EDGE).max(EDGE).round();
    Point::new(within(at.x, screen.width - c.width), within(at.y, screen.height - c.height))
}

/// Where it opens the first time.
pub fn first(size: Sizes, screen: Size) -> Point {
    let c = lume_keyboard_core::size(size);
    let x = match size {
        Sizes::Compact => screen.width - c.width - RIGHT,
        Sizes::Expanded => (screen.width - c.width) / 2.0,
    };
    on_screen(size, Point::new(x, screen.height - c.height - BOTTOM), screen)
}

/// `at`, or the other side of the screen where that covers the text cursor:
/// as far from the top as it was from the bottom, else right over or under
/// the cursor. Where there is no such place it stays.
pub fn clear_of(size: Sizes, at: Point, screen: Size, cursor: Option<Rectangle>) -> Point {
    let Some(cursor) = cursor else { return at };
    let c = lume_keyboard_core::size(size);
    let covers = |p: Point| Rectangle::new(p, c).expand(CLEAR - 1.0).intersects(&cursor);
    if !covers(at) {
        return at;
    }
    let far = screen.height - c.height - at.y;
    let under = at.y + c.height / 2.0 >= screen.height / 2.0;
    let far = if under { far.max(TOP) } else { far.min(screen.height - c.height - BOTTOM) };
    let over_it = cursor.y - CLEAR - c.height;
    let under_it = cursor.y + cursor.height + CLEAR;
    let ways = if under { [far, over_it, under_it] } else { [far, under_it, over_it] };
    ways.into_iter()
        .filter(|y| (EDGE..=screen.height - c.height - EDGE).contains(y))
        .map(|y| on_screen(size, Point::new(at.x, y), screen))
        .find(|p| !covers(*p))
        .unwrap_or(at)
}

/// The other size where this one is: the same middle and the same bottom.
pub fn resized(from: Rectangle, to: Sizes, screen: Size) -> Point {
    let c = lume_keyboard_core::size(to);
    on_screen(to, Point::new(from.center_x() - c.width / 2.0, from.y + from.height - c.height), screen)
}

/// What is remembered.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    #[serde(default)]
    pub outputs: BTreeMap<String, Place>,
}

impl Memory {
    pub fn path() -> Option<PathBuf> {
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
        Some(state.join("lumeos/keyboard.json"))
    }

    /// Nothing, where there is no file or a broken one.
    pub fn load(path: &Path) -> Memory {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    /// Whole or not at all.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, path)
    }

    /// Its size and place on `output`: as it was left, on the screen as it is.
    pub fn on(&self, output: &str, screen: Size) -> (Sizes, Point) {
        let kept = self.outputs.get(output).filter(|p| p.x.is_finite() && p.y.is_finite());
        let size = kept.map_or(Sizes::Compact, Place::size);
        if !fits(size, screen) {
            return (Sizes::Compact, first(Sizes::Compact, screen));
        }
        let at = kept.map_or_else(|| first(size, screen), |p| on_screen(size, Point::new(p.x, p.y), screen));
        (size, at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Size = Size::new(1600.0, 1000.0);

    fn inside(size: Sizes, at: Point, screen: Size) -> bool {
        let c = card(size, at);
        c.x >= EDGE && c.y >= EDGE && c.x + c.width <= screen.width - EDGE && c.y + c.height <= screen.height - EDGE
    }

    #[test]
    fn it_opens_low_on_the_right_or_in_the_middle() {
        assert_eq!(first(Sizes::Compact, SCREEN), Point::new(1106.0, 733.0));
        assert_eq!(first(Sizes::Expanded, SCREEN), Point::new(366.0, 677.0));
    }

    #[test]
    fn never_off_the_screen() {
        for size in [Sizes::Compact, Sizes::Expanded] {
            for at in [(-500.0, -500.0), (5000.0, 5000.0), (800.0, 990.0), (0.0, 0.0)] {
                assert!(inside(size, on_screen(size, Point::new(at.0, at.1), SCREEN), SCREEN), "{at:?}");
            }
        }
        // Kept from a larger screen.
        let mut m = Memory::default();
        m.outputs.insert("DP-1".into(), Place { expanded: true, x: 3000.0, y: 1700.0 });
        let (size, at) = m.on("DP-1", SCREEN);
        assert!(size == Sizes::Expanded && inside(size, at, SCREEN));
        // Too narrow for the large one: the small one.
        let narrow = Size::new(800.0, 1280.0);
        let (size, at) = m.on("DP-1", narrow);
        assert!(size == Sizes::Compact && inside(size, at, narrow));
    }

    #[test]
    fn over_the_cursor_it_goes_to_the_other_side() {
        let at = first(Sizes::Compact, SCREEN);
        let cursor = |x: f32, y: f32| Some(Rectangle { x, y, width: 1.0, height: 18.0 });
        // Not covered, or not known: where it was.
        assert_eq!(clear_of(Sizes::Compact, at, SCREEN, cursor(200.0, 850.0)), at);
        assert_eq!(clear_of(Sizes::Compact, at, SCREEN, None), at);
        // Covered low: on top, clear of the bar.
        assert_eq!(clear_of(Sizes::Compact, at, SCREEN, cursor(1200.0, 850.0)), Point::new(at.x, TOP));
        // Covered on top: at the bottom.
        let up = Point::new(at.x, 60.0);
        let to = clear_of(Sizes::Compact, up, SCREEN, cursor(1200.0, 100.0));
        assert_eq!(to.y, 1000.0 - 247.0 - 60.0);
        // In the middle of a low screen, where the other side covers it too.
        let low = Size::new(1600.0, 560.0);
        let at = Point::new(500.0, 200.0);
        let c = cursor(600.0, 290.0);
        let to = clear_of(Sizes::Compact, at, low, c);
        assert!(inside(Sizes::Compact, to, low));
        assert!(!card(Sizes::Compact, to).intersects(&c.unwrap()), "{to:?}");
        // Nowhere to go: it stays, on the screen.
        let tiny = Size::new(1600.0, 300.0);
        let at = Point::new(500.0, 20.0);
        assert_eq!(clear_of(Sizes::Compact, at, tiny, cursor(600.0, 140.0)), at);
    }

    #[test]
    fn the_other_size_has_the_same_middle_and_bottom() {
        let from = card(Sizes::Compact, Point::new(600.0, 600.0));
        let to = card(Sizes::Expanded, resized(from, Sizes::Expanded, SCREEN));
        assert_eq!((to.center_x(), to.y + to.height), (from.center_x(), from.y + from.height));
        // Next to the side it stays on the screen.
        let from = card(Sizes::Compact, first(Sizes::Compact, SCREEN));
        assert!(inside(Sizes::Expanded, resized(from, Sizes::Expanded, SCREEN), SCREEN));
    }

    #[test]
    fn each_output_remembers_its_own() {
        let dir = std::env::temp_dir().join(format!("lume-keyboard-test-{}", std::process::id()));
        let path = dir.join("lumeos/keyboard.json");
        assert_eq!(Memory::load(&path), Memory::default());
        let mut m = Memory::default();
        m.outputs.insert("DP-1".into(), Place::of(Sizes::Expanded, Point::new(300.0, 400.0)));
        m.outputs.insert("eDP-1".into(), Place::of(Sizes::Compact, Point::new(20.0, 30.0)));
        m.save(&path).unwrap();
        let back = Memory::load(&path);
        assert_eq!(back, m);
        assert_eq!(back.on("DP-1", SCREEN), (Sizes::Expanded, Point::new(300.0, 400.0)));
        assert_eq!(back.on("eDP-1", SCREEN), (Sizes::Compact, Point::new(20.0, 30.0)));
        assert_eq!(back.on("HDMI-A-1", SCREEN).1, first(Sizes::Compact, SCREEN));
        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(Memory::load(&path), Memory::default());
        let _ = std::fs::remove_dir_all(dir);
    }
}
