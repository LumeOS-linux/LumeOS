// SPDX-License-Identifier: GPL-3.0-or-later
//! The small layer surface that holds the pill, and the geometry of dragging it.
//!
//! Every message makes iced redraw each of its surfaces, so what the pill costs the GPU is the
//! size of its surface. It lives in one just large enough for itself, never in a full screen one.

use std::sync::Mutex;
use std::time::Duration;

use cosmic::iced::platform_specific::shell::commands::layer_surface::KeyboardInteractivity;
use cosmic::iced::widget::canvas::{self, Geometry};
use cosmic::iced::{Event, Point, Rectangle, Size, Vector, mouse, window};

use crate::{ANSWER_MAX_H, Msg, PILL_H, SETTINGS_H, SETTINGS_W};

/// Room around the pill and the cards for their shadows.
const SHADOW: f32 = 28.0;
/// Distance from the top of the surface to the pill.
pub const TOP: f32 = 16.0;
pub const WIDTH: f32 = SETTINGS_W + 2.0 * SHADOW;
/// The pill with a two line speech bubble under it.
const COMPACT: Size = Size::new(WIDTH, 156.0);
/// The pill and the longest answer.
const TALK: Size = Size::new(WIDTH, TOP + PILL_H + 8.0 + ANSWER_MAX_H + SHADOW);
const EXPANDED: Size = Size::new(WIDTH, TOP + PILL_H + 10.0 + SETTINGS_H + 56.0 + SHADOW + 12.0);

/// Pointer positions arrive at the rate of the mouse, up to 1000 per second. No monitor needs that.
pub const MOVE_EVERY: Duration = Duration::from_millis(6);

/// `bubble` is the height of the answer under the pill.
pub fn size(settings_open: bool, bubble: f32) -> Size {
    if settings_open {
        EXPANDED
    } else if TOP + PILL_H + 8.0 + bubble <= COMPACT.height {
        COMPACT
    } else if bubble > ANSWER_MAX_H {
        // A question is shown whole, whatever it takes.
        Size::new(WIDTH, TOP + PILL_H + 8.0 + bubble + SHADOW)
    } else {
        // One height for all, so an answer that is still coming does not resize at every word.
        TALK
    }
}

/// One surface showing the pill.
#[derive(Debug, Clone)]
pub struct Panel {
    pub id: window::Id,
    pub output: String,
    /// Top left corner, local to `output`.
    pub at: Point,
    pub size: Size,
    pub margin: [i32; 4],
    pub zone: Vec<Rectangle>,
    pub keyboard: KeyboardInteractivity,
    /// The compositor gave it a size, so it draws from now on.
    pub opened: bool,
    /// The pill has been on screen here for a frame, so the other copies of it can go.
    pub shown: bool,
    /// Keeps the surface but draws nothing.
    pub blank: bool,
}

/// The pointer holds the pill.
///
/// Wayland reports the pointer relative to the surface that was pressed, so that one stays still
/// until the release and a second one, the ghost, is what the user sees moving.
#[derive(Debug, Clone)]
pub struct Drag {
    /// Corner of the pressed surface on the desktop.
    pub origin: Point,
    pub press: Option<Point>,
    pub from_orb: bool,
    pub moved: bool,
}

impl Drag {
    /// Desktop position of the pointer and of the pill (top centre) when the pointer is at `at`.
    /// `None` while it is still a click.
    pub fn follow(&mut self, at: Point) -> Option<(Point, Point)> {
        let press = *self.press.get_or_insert(at);
        let slack = if self.from_orb { 6.0 } else { 4.0 };
        self.moved |= (at.x - press.x).hypot(at.y - press.y) > slack;
        let pill = self.origin + Vector::new(WIDTH * 0.5, TOP) + (at - press);
        self.moved
            .then(|| (self.origin + Vector::new(at.x, at.y), pill))
    }
}

/// Monitor under the pointer and where the pill goes in it (top centre, local to that monitor).
///
/// Monitors of different heights leave gaps beside them: there the one in the same column wins,
/// and outside of all of them the pill stays on `home`.
pub fn landing(
    monitors: &[Rectangle],
    home: usize,
    pointer: Point,
    pill: Point,
    half_width: f32,
) -> (usize, Point) {
    let index = monitors
        .iter()
        .position(|m| m.contains(pointer))
        .or_else(|| {
            monitors
                .iter()
                .position(|m| pointer.x >= m.x && pointer.x < m.x + m.width)
        })
        .unwrap_or(home);
    let m = monitors[index];
    let min_x = (half_width + 8.0).min(m.width * 0.5);
    let max_x = (m.width - half_width - 8.0).max(min_x);
    let max_y = (m.height - 80.0).max(16.0);
    let spot = Point::new(
        (pill.x - m.x).clamp(min_x, max_x).round(),
        (pill.y - m.y).clamp(8.0, max_y).round(),
    );
    (index, spot)
}

/// Where the pill goes (top centre) for the `card` under it to be on the screen as a whole: where it is, or as far in as that takes. On a
/// screen that is too small the top of it counts, where the pill is.
pub fn with_room(monitor: Size, pill: Point, card: Size) -> Point {
    const EDGE: f32 = 8.0;
    let half = card.width * 0.5 + EDGE;
    let lowest = monitor.height - EDGE - card.height - PILL_H;
    let x = if monitor.width >= 2.0 * half { pill.x.clamp(half, monitor.width - half) } else { monitor.width * 0.5 };
    Point::new(x, pill.y.min(lowest).max(EDGE.min(pill.y)))
}

/// `[top, right, bottom, left]` that put a surface anchored to the four edges at `at`.
///
/// The margins add up to the monitor, so the compositor never shrinks the surface to make it fit,
/// not even when part of it is off screen.
pub fn margin(monitor: Size, at: Point, size: Size) -> [i32; 4] {
    let (left, top) = (at.x.round(), at.y.round());
    [
        top,
        monitor.width.round() - left - size.width,
        monitor.height.round() - top - size.height,
        left,
    ]
    .map(|v| v as i32)
}

/// Keeps the grabbing hand while the pointer is far from the surface it pressed.
pub struct HoldCursor;

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for HoldCursor {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        _renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        Vec::new()
    }

    fn mouse_interaction(
        &self,
        _state: &(),
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        mouse::Interaction::Grabbing
    }
}

struct Pointer {
    at: Point,
    held: bool,
    /// A `PointerHeld` is on its way and will read the latest position.
    due: bool,
    told: Option<Point>,
}

static POINTER: Mutex<Pointer> = Mutex::new(Pointer {
    at: Point::ORIGIN,
    held: false,
    due: false,
    told: None,
});

/// Turns pointer events into messages, as few as possible: one message redraws the pill.
/// Nothing while the pointer only passes over it.
pub fn pointer_message(event: &Event) -> Option<Msg> {
    let Event::Mouse(event) = event else {
        return None;
    };
    let mut pointer = POINTER.lock().unwrap_or_else(|e| e.into_inner());
    match event {
        mouse::Event::CursorMoved { position } => {
            pointer.at = *position;
            let first = pointer.held && !pointer.due;
            pointer.due |= first;
            first.then_some(Msg::PointerHeld)
        }
        mouse::Event::ButtonPressed(mouse::Button::Left) => {
            pointer.held = true;
            Some(Msg::PointerPressed(pointer.at))
        }
        mouse::Event::ButtonReleased(mouse::Button::Left) => {
            pointer.held = false;
            Some(Msg::PointerReleased(pointer.at))
        }
        _ => None,
    }
}

/// Where the held pointer went since the last call. After `Some`, call again in [`MOVE_EVERY`];
/// `None` means it stopped, and the next move sends a new `PointerHeld`.
pub fn next_position() -> Option<Point> {
    let mut pointer = POINTER.lock().unwrap_or_else(|e| e.into_inner());
    let moved = pointer.held && pointer.told != Some(pointer.at);
    pointer.told = moved.then_some(pointer.at);
    pointer.due = moved;
    pointer.told
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1920x1200 laptop with a 2560x1440 monitor on its right.
    const DESK: [Rectangle; 2] = [
        Rectangle {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1200.0,
        },
        Rectangle {
            x: 1920.0,
            y: 0.0,
            width: 2560.0,
            height: 1440.0,
        },
    ];

    fn drag(from_orb: bool) -> Drag {
        // Pressed with the pill at (960, 44) on the laptop.
        let origin = Point::new(960.0 - WIDTH * 0.5, 44.0 - TOP);
        Drag {
            origin,
            press: Some(Point::new(200.0, 36.0)),
            from_orb,
            moved: false,
        }
    }

    #[test]
    fn the_pill_moves_exactly_as_much_as_the_pointer() {
        let (_, pill) = drag(false).follow(Point::new(-100.0, 536.0)).unwrap();
        assert_eq!(pill, Point::new(660.0, 544.0));
    }

    #[test]
    fn a_shaky_click_is_not_a_drag_but_a_drag_stays_one() {
        let mut orb = drag(true);
        assert!(orb.follow(Point::new(204.0, 39.0)).is_none());
        assert!(orb.follow(Point::new(208.0, 36.0)).is_some());
        assert!(orb.follow(Point::new(200.0, 36.0)).is_some());
        assert!(drag(false).follow(Point::new(205.0, 36.0)).is_some());
    }

    #[test]
    fn the_pill_changes_monitor_with_the_pointer_and_back() {
        let (index, spot) = landing(&DESK, 0, Point::new(2600.0, 300.0), Point::new(2650.0, 290.0), 110.0);
        assert_eq!((index, spot), (1, Point::new(730.0, 290.0)));
        let (index, spot) = landing(&DESK, 1, Point::new(1900.0, 300.0), Point::new(1950.0, 290.0), 110.0);
        assert_eq!((index, spot), (0, Point::new(1802.0, 290.0)));
    }

    #[test]
    fn gaps_beside_a_shorter_monitor_do_not_lose_the_pill() {
        let below = Point::new(500.0, 1300.0);
        assert_eq!(landing(&DESK, 1, below, below, 110.0), (0, Point::new(500.0, 1120.0)));
        let outside = Point::new(-50.0, -50.0);
        assert_eq!(landing(&DESK, 1, outside, outside, 110.0), (1, Point::new(118.0, 8.0)));
    }

    #[test]
    fn a_pill_at_an_edge_moves_in_only_as_far_as_its_card_needs() {
        let screen = DESK[1].size();
        let card = Size::new(420.0, 374.0);
        for (name, pill, there) in [
            ("in the middle", Point::new(1280.0, 44.0), Point::new(1280.0, 44.0)),
            ("at the bottom", Point::new(1280.0, 1360.0), Point::new(1280.0, 1018.0)),
            ("in a corner", Point::new(118.0, 1360.0), Point::new(218.0, 1018.0)),
            ("at the right", Point::new(2442.0, 8.0), Point::new(2342.0, 8.0)),
        ] {
            let at = with_room(screen, pill, card);
            assert_eq!(at, there, "{name}");
            assert!(at.y + PILL_H + card.height <= screen.height && at.x + card.width * 0.5 <= screen.width, "{name}");
        }
        // Too little of a screen for all of it: the pill stays in sight.
        assert_eq!(with_room(Size::new(400.0, 300.0), Point::new(200.0, 220.0), card), Point::new(200.0, 8.0));
    }

    #[test]
    fn margins_fill_the_monitor_even_off_screen() {
        for at in [Point::new(-150.0, -8.0), Point::new(2200.0, 1350.0)] {
            let [top, right, bottom, left] = margin(DESK[1].size(), at, COMPACT);
            assert_eq!((left, top), (at.x as i32, at.y as i32));
            assert_eq!(left + right + COMPACT.width as i32, 2560);
            assert_eq!(top + bottom + COMPACT.height as i32, 1440);
        }
    }

    #[test]
    fn a_thousand_moves_are_one_message_and_the_last_position_is_never_lost() {
        let moved = |x| {
            let position = Point::new(x, 0.0);
            pointer_message(&Event::Mouse(mouse::Event::CursorMoved { position }))
        };
        assert!(moved(1.0).is_none(), "passing over the pill must not redraw it");
        pointer_message(&Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
        assert!(matches!(moved(2.0), Some(Msg::PointerHeld)));
        assert_eq!(next_position(), Some(Point::new(2.0, 0.0)));
        assert!((3..1000).all(|x| moved(x as f32).is_none()));
        assert_eq!(next_position(), Some(Point::new(999.0, 0.0)));
        assert_eq!(next_position(), None);
        assert!(matches!(moved(5.0), Some(Msg::PointerHeld)));
        pointer_message(&Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
        assert_eq!(next_position(), None);
    }
}
