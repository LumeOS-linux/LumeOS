// SPDX-License-Identifier: GPL-3.0-only
//! The stage: the image on screen. Drawing is the COSMIC viewer's canvas
//! (`ViewerCanvas`, fed from the `ViewportManager`); the input is ours, as
//! in GNOME's Image Viewer: the wheel and a pinch zoom at the pointer, the touchpad pans
//! a zoomed image and swipes sideways to the previous/next image, Ctrl+scroll
//! zooms, dragging pans, a double click toggles fullscreen, a right click
//! opens the menu.

use std::time::{Duration, Instant};

use cosmic::iced::mouse::{self, Button, Cursor, ScrollDelta};
use cosmic::iced::widget::canvas::{Action, Event, Geometry, Program};
use cosmic::iced::{Length, Point, Rectangle, Size, Vector, keyboard};
use cosmic::widget::canvas::Cache;
use cosmic::{Element, Renderer, Theme, widget};
use viewer_canvas::program::ViewerCanvas;
use viewer_canvas::{CanvasMessage, Interaction, ViewportManager};

/// Two presses this close make a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Touchpad pixels to one zoom step: `factor = 1 + px * RATE`.
const PIXEL_ZOOM_RATE: f32 = 0.0025;
/// One wheel notch.
const WHEEL_ZOOM: f32 = 1.25;
/// Sideways touchpad travel that turns the page.
const SWIPE_PX: f32 = 90.0;
/// A pause this long between scroll events ends a swipe gesture.
const GESTURE_GAP: Duration = Duration::from_millis(220);

#[derive(Clone, Copy, Debug)]
pub enum StageEvent {
    /// Pan to this offset (from the center).
    Pan(Vector),
    /// Zoom by `factor` keeping the image point under `at` (relative to
    /// the stage's center) where it is.
    ZoomAt(f32, Vector),
    /// A sideways swipe: -1 previous, +1 next.
    Swipe(i8),
    DoubleClick,
    /// Right click at this point of the stage.
    Menu(Point),
}

/// The input state the canvas keeps between events.
#[derive(Default)]
pub struct State {
    drag: Option<(Point, Vector)>,
    last_press: Option<Instant>,
    swipe: f32,
    swiped: bool,
    last_scroll: Option<Instant>,
    ctrl: bool,
}

struct Stage<'a> {
    manager: &'a ViewportManager,
    cache: &'a Cache,
}

impl Stage<'_> {
    fn inner(&self) -> ViewerCanvas<'_> {
        ViewerCanvas {
            image: self.manager.image(),
            frame_index: self.manager.frame_index(),
            cache: self.cache,
            zoom: self.manager.zoom(),
            pan: self.manager.pan(),
            active_tool: None,
            select_target: None,
            operations: &[],
            preview: None,
            overlay_only: false,
        }
    }

    /// The image is larger than the stage: dragging and scrolling pan it.
    fn overflows(&self, bounds: Rectangle) -> bool {
        let Some(size) = scaled_size(self.manager, bounds.size()) else { return false };
        size.width > bounds.width + 0.5 || size.height > bounds.height + 0.5
    }
}

/// The image's size on screen at the current zoom.
pub fn scaled_size(manager: &ViewportManager, stage: Size) -> Option<Size> {
    let image = manager.image()?;
    let (w, h) = (image.width as f32, image.height as f32);
    let fit = (stage.width / w).min(stage.height / h).min(1.0);
    let scale = manager.zoom() * fit;
    Some(Size::new(w * scale, h * scale))
}

impl Program<StageEvent, Theme, Renderer> for Stage<'_> {
    type State = State;

    fn update(&self, state: &mut State, event: &Event, bounds: Rectangle, cursor: Cursor) -> Option<Action<StageEvent>> {
        self.manager.last_bounds().set(bounds);
        if let Event::Keyboard(keyboard::Event::ModifiersChanged(m)) = event {
            state.ctrl = m.control();
            return None;
        }
        let Event::Mouse(event) = event else { return None };

        if let Some((start, start_pan)) = state.drag {
            match event {
                mouse::Event::CursorMoved { .. } => {
                    let p = cursor.position_from(bounds.position())?;
                    return Some(Action::publish(StageEvent::Pan(start_pan + (p - start))).and_capture());
                }
                mouse::Event::ButtonReleased(Button::Left) | mouse::Event::CursorLeft => {
                    state.drag = None;
                    return Some(Action::capture());
                }
                _ => {}
            }
        }

        let p = cursor.position_in(bounds)?;
        let center = Vector::new(bounds.width / 2.0, bounds.height / 2.0);
        let at = Vector::new(p.x, p.y) - center;
        match event {
            mouse::Event::ButtonPressed(Button::Right) => Some(Action::publish(StageEvent::Menu(p)).and_capture()),
            mouse::Event::ButtonPressed(Button::Left) => {
                let now = Instant::now();
                if state.last_press.is_some_and(|t| now - t < DOUBLE_CLICK) {
                    state.last_press = None;
                    state.drag = None;
                    return Some(Action::publish(StageEvent::DoubleClick).and_capture());
                }
                state.last_press = Some(now);
                if self.overflows(bounds) {
                    state.drag = Some((p, self.manager.pan()));
                }
                Some(Action::capture())
            }
            // Touchpad pinch: zoom at the pointer.
            mouse::Event::Pinched { delta, .. } => {
                Some(Action::publish(StageEvent::ZoomAt((1.0 + delta).clamp(0.5, 2.0), at)).and_capture())
            }
            mouse::Event::WheelScrolled { delta } => {
                let now = Instant::now();
                if state.last_scroll.is_none_or(|t| now - t > GESTURE_GAP) {
                    state.swipe = 0.0;
                    state.swiped = false;
                }
                state.last_scroll = Some(now);
                let ev = match *delta {
                    // A mouse wheel zooms, as in GNOME's Image Viewer.
                    ScrollDelta::Lines { y, .. } => {
                        if y == 0.0 {
                            return Some(Action::capture());
                        }
                        StageEvent::ZoomAt(if y > 0.0 { WHEEL_ZOOM } else { 1.0 / WHEEL_ZOOM }, at)
                    }
                    ScrollDelta::Pixels { x, y } if state.ctrl => {
                        let px = if y != 0.0 { y } else { x };
                        StageEvent::ZoomAt((1.0 + px * PIXEL_ZOOM_RATE).clamp(0.5, 2.0), at)
                    }
                    ScrollDelta::Pixels { x, y } if self.overflows(bounds) => {
                        StageEvent::Pan(self.manager.pan() + Vector::new(x, y))
                    }
                    ScrollDelta::Pixels { x, y } => {
                        // Fitted image: a sideways swipe turns the page,
                        // once per gesture.
                        if state.swiped || x.abs() < y.abs() {
                            return Some(Action::capture());
                        }
                        state.swipe += x;
                        if state.swipe.abs() < SWIPE_PX {
                            return Some(Action::capture());
                        }
                        state.swiped = true;
                        // Fingers moving left bring the next image.
                        StageEvent::Swipe(if state.swipe < 0.0 { 1 } else { -1 })
                    }
                };
                Some(Action::publish(ev).and_capture())
            }
            _ => None,
        }
    }

    fn draw(&self, _state: &State, renderer: &Renderer, theme: &Theme, bounds: Rectangle, cursor: Cursor) -> Vec<Geometry> {
        self.manager.last_bounds().set(bounds);
        let inner = self.inner();
        <ViewerCanvas<'_> as Program<CanvasMessage, Theme, Renderer>>::draw(
            &inner,
            &Interaction::None,
            renderer,
            theme,
            bounds,
            cursor,
        )
    }

    fn mouse_interaction(&self, state: &State, bounds: Rectangle, cursor: Cursor) -> mouse::Interaction {
        if state.drag.is_some() {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) && self.overflows(bounds) {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

pub fn view<'a>(manager: &'a ViewportManager, cache: &'a Cache) -> Element<'a, StageEvent> {
    widget::canvas(Stage { manager, cache }).width(Length::Fill).height(Length::Fill).into()
}

/// Keeps a zoomed image from being dragged past the stage's edges.
pub fn clamp_pan(manager: &ViewportManager, pan: Vector) -> Vector {
    let bounds = manager.last_bounds().get();
    let Some(size) = scaled_size(manager, bounds.size()) else { return Vector::ZERO };
    let max_x = (size.width - bounds.width).max(0.0) / 2.0;
    let max_y = (size.height - bounds.height).max(0.0) / 2.0;
    Vector::new(pan.x.clamp(-max_x, max_x), pan.y.clamp(-max_y, max_y))
}
