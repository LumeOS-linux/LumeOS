// SPDX-License-Identifier: GPL-3.0-only
//! lume: kitty's cursor animations for the terminal widget. The trail is a
//! port of kitty/cursor_trail.c (kitty 0.51); the blink fades in and out
//! like kitty's `cursor_blink_interval 0.5 ease-in-out`.
//!
//! The trail is a quadrilateral from where the cursor was to where it is.
//! Each of its four corners moves towards the matching corner of the cursor
//! exponentially, the corners on the cursor's side fast and the far ones
//! slow, so the trail stretches and shrinks into the cursor instead of
//! jumping.
//!
//! Frames are asked for only while the trail moves or the cursor fades; the
//! blink stops [`BLINK_STOP_AFTER`] after the last key, so an idle terminal
//! draws nothing.

use std::time::{Duration, Instant};

use cosmic::iced::{Point, Rectangle, window::RedrawRequest};

/// How the terminal widget animates its cursor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorAnimation {
    /// COSMIC Terminal's cursor: steady, no trail.
    #[default]
    Off,
    /// A blink that turns on and off, no trail (animations turned off).
    Blink,
    /// The trail and a blink that fades.
    Full,
}

/// kitty's `cursor_trail_decay`: the seconds the nearest and the farthest
/// corners take to get within 1/1024 of the cursor.
const DECAY_FAST: f32 = 0.2;
const DECAY_SLOW: f32 = 0.6;
/// kitty's `cursor_trail_start_threshold`: a move of up to this many cells in
/// both axes snaps instead of starting a trail (one keystroke does not).
const START_THRESHOLD: i32 = 1;
/// kitty's `cursor_blink_interval`: each fade, out or in.
const BLINK_INTERVAL: f32 = 0.5;
/// kitty's `cursor_stop_blinking_after`: steady (and no frames) after this
/// long without a key.
const BLINK_STOP_AFTER: Duration = Duration::from_secs(15);
/// The longest step the trail takes in the first frame after it moves to
/// another terminal (a tab): one frame at 60 FPS, as in kitty.
const TERMINAL_CHANGE_MAX_STEP: Duration = Duration::from_micros(16_667);
/// The pace of a fade's frames.
const FADE_FRAME: Duration = Duration::from_millis(16);

/// Corner `i` is the cursor's x edge `CORNER_X[i]` and y edge `CORNER_Y[i]`
/// (edges: [left, right], [top, bottom]).
const CORNER_X: [usize; 4] = [1, 1, 0, 0];
const CORNER_Y: [usize; 4] = [0, 1, 1, 0];

/// The cursor as the widget sees it in one frame.
pub struct CursorFrame {
    /// The cursor as drawn, relative to the text area; `None` when it is not
    /// drawn (hidden by the program, scrolled out of view).
    pub rect: Option<Rectangle>,
    /// Which terminal (tab) it is in.
    pub terminal: usize,
    /// The cell's width and height, and the text area's (in pixels).
    pub geometry: [f32; 4],
    /// No trail for this move: a selection is being made.
    pub snap: bool,
}

pub struct CursorAnim {
    edge_x: [f32; 2],
    edge_y: [f32; 2],
    edge_valid: bool,
    corner_x: [f32; 4],
    corner_y: [f32; 4],
    opacity: f32,
    needs_render: bool,
    updated_at: Option<Instant>,
    terminal: usize,
    geometry: [f32; 4],
    key_at: Option<Instant>,
    alpha: f32,
}

impl Default for CursorAnim {
    fn default() -> Self {
        Self {
            edge_x: [0.0; 2],
            edge_y: [0.0; 2],
            edge_valid: false,
            corner_x: [0.0; 4],
            corner_y: [0.0; 4],
            opacity: 0.0,
            needs_render: false,
            updated_at: None,
            terminal: 0,
            geometry: [0.0; 4],
            key_at: None,
            alpha: 1.0,
        }
    }
}

/// CSS-like ease-in-out.
fn ease_in_out(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

impl CursorAnim {
    /// A key was pressed: the cursor shows steadily and the blink restarts.
    ///
    /// Returns `true` only when the cursor was dimmed (`alpha < 1.0`) and
    /// needs an immediate redraw to light back up; when it is already fully
    /// lit, the PTY echo triggers the next frame so a keystroke does not draw
    /// twice.
    pub fn key_pressed(&mut self, now: Instant) -> bool {
        let was_dimmed = self.alpha < 1.0;
        self.key_at = Some(now);
        self.alpha = 1.0;
        was_dimmed
    }

    /// The cursor's opacity in this frame (the blink).
    pub fn alpha(&self) -> f32 {
        self.alpha
    }

    /// The trail's corners (relative to the text area, like the cursor) and
    /// its opacity, while there is one to draw.
    pub fn trail(&self) -> Option<([Point; 4], f32)> {
        (self.needs_render && self.opacity > 0.0).then(|| {
            (
                std::array::from_fn(|i| Point::new(self.corner_x[i], self.corner_y[i])),
                self.opacity,
            )
        })
    }

    /// Advances the animations to `now`; returns when the next frame is
    /// needed, if any.
    pub fn step(
        &mut self,
        now: Instant,
        frame: CursorFrame,
        mode: CursorAnimation,
        focused: bool,
    ) -> Option<RedrawRequest> {
        let trail = self.step_trail(now, frame, mode == CursorAnimation::Full && focused);
        let blink = self.step_blink(now, mode, focused);
        if !focused {
            return None;
        }
        if trail {
            Some(RedrawRequest::NextFrame)
        } else {
            blink.map(RedrawRequest::At)
        }
    }

    /// kitty's update_cursor_trail(); true while the trail needs frames.
    fn step_trail(&mut self, now: Instant, frame: CursorFrame, enabled: bool) -> bool {
        let mut terminal_changed = false;
        // A new cell size (zoom, font) or text area (resize, as kitty's live
        // resize) moves the cursor without a jump: no trail for it.
        let mut snap = !enabled || frame.snap || frame.geometry != self.geometry;
        self.geometry = frame.geometry;
        let cell = (frame.geometry[0], frame.geometry[1]);
        if let Some(r) = frame.rect {
            let edge_x = [r.x, r.x + r.width];
            let edge_y = [r.y, r.y + r.height];
            if edge_x != self.edge_x || edge_y != self.edge_y {
                terminal_changed = self.terminal != 0 && self.terminal != frame.terminal;
            }
            // The first cursor seen comes from nowhere: no trail.
            snap |= !self.edge_valid;
            self.terminal = frame.terminal;
            self.edge_valid = true;
            self.edge_x = edge_x;
            self.edge_y = edge_y;
        }
        let visible = frame.rect.is_some();

        // Idle frames do not step the trail, so the time since the last one
        // can be long when the cursor moves to another tab: limit the first
        // step then, or the trail would jump all the way at once.
        let since_last = self.updated_at.map_or(Duration::ZERO, |at| now.saturating_duration_since(at));
        let corner_dt = if terminal_changed { since_last.min(TERMINAL_CHANGE_MAX_STEP) } else { since_last };

        // should_skip_cursor_trail_update()
        let skip = snap
            || (!visible && self.opacity <= 0.0)
            || (!terminal_changed && !self.needs_render && {
                let dx = ((self.corner_x[0] - self.edge_x[1]) / cell.0).round() as i32;
                let dy = ((self.corner_y[0] - self.edge_y[0]) / cell.1).round() as i32;
                dx.abs() <= START_THRESHOLD && dy.abs() <= START_THRESHOLD
            });

        // update_cursor_trail_corners()
        if skip {
            for i in 0..4 {
                self.corner_x[i] = self.edge_x[CORNER_X[i]];
                self.corner_y[i] = self.edge_y[CORNER_Y[i]];
            }
        } else if !corner_dt.is_zero() {
            let center_x = (self.edge_x[0] + self.edge_x[1]) * 0.5;
            let center_y = (self.edge_y[0] + self.edge_y[1]) * 0.5;
            let diag_2 = (self.edge_x[1] - self.edge_x[0]).hypot(self.edge_y[1] - self.edge_y[0]) * 0.5;
            let dt = corner_dt.as_secs_f32();
            // The dot product of each corner's way to the cursor with the
            // cursor's center-to-corner direction: the corners on the side
            // the cursor went to move fastest.
            let mut dx = [0.0f32; 4];
            let mut dy = [0.0f32; 4];
            let mut dot = [0.0f32; 4];
            for i in 0..4 {
                let tx = self.edge_x[CORNER_X[i]];
                let ty = self.edge_y[CORNER_Y[i]];
                dx[i] = tx - self.corner_x[i];
                dy[i] = ty - self.corner_y[i];
                if dx[i].abs() < 1e-6 && dy[i].abs() < 1e-6 {
                    dx[i] = 0.0;
                    dy[i] = 0.0;
                    continue;
                }
                dot[i] = (dx[i] * (tx - center_x) + dy[i] * (ty - center_y)) / diag_2 / dx[i].hypot(dy[i]);
            }
            let min_dot = dot.iter().copied().fold(f32::MAX, f32::min);
            let max_dot = dot.iter().copied().fold(f32::MIN, f32::max);
            for i in 0..4 {
                if dx[i] == 0.0 && dy[i] == 0.0 {
                    continue;
                }
                let decay = if min_dot == max_dot {
                    DECAY_SLOW
                } else {
                    DECAY_SLOW + (DECAY_FAST - DECAY_SLOW) * (dot[i] - min_dot) / (max_dot - min_dot)
                };
                let step = 1.0 - (-10.0 * dt / decay).exp2();
                self.corner_x[i] += dx[i] * step;
                self.corner_y[i] += dy[i] * step;
            }
        }

        // update_cursor_trail_opacity(): in and out with the cursor.
        let d = since_last.as_secs_f32() / DECAY_SLOW;
        self.opacity = if visible { (self.opacity + d).min(1.0) } else { (self.opacity - d).max(0.0) };

        // update_cursor_trail_needs_render(): until every corner is within
        // half a pixel of the cursor.
        let needs_render_prev = self.needs_render;
        self.needs_render = (0..4).any(|i| {
            (self.edge_x[CORNER_X[i]] - self.corner_x[i]).abs() >= 0.5
                || (self.edge_y[CORNER_Y[i]] - self.corner_y[i]).abs() >= 0.5
        });
        self.updated_at = Some(now);
        self.needs_render || needs_render_prev
    }

    /// The blink: steady for an interval after a key, then fading out and in
    /// (or turning off and on with no animations); steady again after
    /// [`BLINK_STOP_AFTER`]. Returns when the next frame is needed, if any.
    fn step_blink(&mut self, now: Instant, mode: CursorAnimation, focused: bool) -> Option<Instant> {
        self.alpha = 1.0;
        if mode == CursorAnimation::Off || !focused {
            return None;
        }
        let key_at = *self.key_at.get_or_insert(now);
        let since = now.saturating_duration_since(key_at);
        let phase = since.as_secs_f32() / BLINK_INTERVAL;
        let interval = phase as u32;
        let t = phase - interval as f32;
        let next_interval = key_at + Duration::from_secs_f32((interval + 1) as f32 * BLINK_INTERVAL);
        // Odd intervals fade out from fully on: stop for good at the start
        // of the first one past BLINK_STOP_AFTER, so it stops while on.
        let fading_out = interval % 2 == 1;
        let stop = (BLINK_STOP_AFTER.as_secs_f32() / BLINK_INTERVAL).ceil() as u32 | 1;
        if interval >= stop {
            return None;
        }
        if interval == 0 {
            // On: the first fade starts after one interval.
            return Some(next_interval);
        }
        if mode == CursorAnimation::Blink {
            self.alpha = if fading_out { 0.0 } else { 1.0 };
            return Some(next_interval);
        }
        let eased = ease_in_out(t);
        self.alpha = if fading_out { 1.0 - eased } else { eased };
        Some(now + FADE_FRAME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::Size;

    fn sample_frame() -> CursorFrame {
        CursorFrame {
            rect: Some(Rectangle::new(Point::new(0.0, 0.0), Size::new(8.0, 16.0))),
            terminal: 1,
            geometry: [8.0, 16.0, 640.0, 480.0],
            snap: false,
        }
    }

    #[test]
    fn key_pressed_while_lit_skips_redraw_and_keeps_cursor_steady() {
        let mut anim = CursorAnim::default();
        let t0 = Instant::now();
        let req = anim.step(t0, sample_frame(), CursorAnimation::Full, true);
        assert_eq!(anim.alpha(), 1.0);
        assert_eq!(req, Some(RedrawRequest::At(t0 + Duration::from_millis(500))));

        // Typing while already lit resets the blink deadline without asking
        // for a redundant pre-echo redraw.
        let t_key = t0 + Duration::from_millis(200);
        assert!(!anim.key_pressed(t_key));
        assert_eq!(anim.alpha(), 1.0);

        // When the original 500 ms timer fires, the cursor stays fully lit
        // because the keypress pushed the fade start back to t_key + 500 ms.
        let req = anim.step(
            t0 + Duration::from_millis(500),
            sample_frame(),
            CursorAnimation::Full,
            true,
        );
        assert_eq!(anim.alpha(), 1.0);
        assert_eq!(
            req,
            Some(RedrawRequest::At(t_key + Duration::from_millis(500)))
        );
    }

    #[test]
    fn key_pressed_while_fading_requests_redraw_and_restores_opacity() {
        let mut anim = CursorAnim::default();
        let t0 = Instant::now();
        anim.step(t0, sample_frame(), CursorAnimation::Full, true);

        // Mid fade-out: alpha is strictly below 1.0.
        let t_fade = t0 + Duration::from_millis(750);
        anim.step(t_fade, sample_frame(), CursorAnimation::Full, true);
        assert!(anim.alpha() < 1.0);

        // Keypress while dimmed must ask for a redraw and snap back to lit.
        let t_key = t_fade + Duration::from_millis(10);
        assert!(anim.key_pressed(t_key));
        assert_eq!(anim.alpha(), 1.0);

        // Subsequent redraw stays steady instead of scheduling a 16 ms fade.
        let req = anim.step(
            t_key + Duration::from_millis(5),
            sample_frame(),
            CursorAnimation::Full,
            true,
        );
        assert_eq!(anim.alpha(), 1.0);
        assert_eq!(
            req,
            Some(RedrawRequest::At(t_key + Duration::from_millis(500)))
        );
    }

    #[test]
    fn key_pressed_while_off_in_blink_mode_requests_redraw() {
        let mut anim = CursorAnim::default();
        let t0 = Instant::now();
        anim.step(t0, sample_frame(), CursorAnimation::Blink, true);

        let t_off = t0 + Duration::from_millis(600);
        anim.step(t_off, sample_frame(), CursorAnimation::Blink, true);
        assert_eq!(anim.alpha(), 0.0);

        assert!(anim.key_pressed(t_off + Duration::from_millis(10)));
        assert_eq!(anim.alpha(), 1.0);
    }

    #[test]
    fn unfocused_cancels_fade_blink_and_returns_none() {
        let mut anim = CursorAnim::default();
        let t0 = Instant::now();
        anim.step(t0, sample_frame(), CursorAnimation::Full, true);

        // Mid fade-out while focused: requests 16 ms fade frames.
        let t_fade = t0 + Duration::from_millis(750);
        assert!(anim.step(t_fade, sample_frame(), CursorAnimation::Full, true).is_some());
        assert!(anim.alpha() < 1.0);

        // Losing focus cancels scheduled frames immediately and restores opacity.
        let t_blur = t_fade + Duration::from_millis(10);
        assert_eq!(anim.step(t_blur, sample_frame(), CursorAnimation::Full, false), None);
        assert_eq!(anim.alpha(), 1.0);
    }

    #[test]
    fn unfocused_snaps_trail_and_returns_none() {
        let mut anim = CursorAnim::default();
        let t0 = Instant::now();
        anim.step(t0, sample_frame(), CursorAnimation::Full, true);

        // Jump cursor far across the screen while focused to start a trail.
        let mut jumped = sample_frame();
        jumped.rect = Some(Rectangle::new(Point::new(320.0, 240.0), Size::new(8.0, 16.0)));
        let t1 = t0 + Duration::from_millis(16);
        assert_eq!(
            anim.step(t1, jumped, CursorAnimation::Full, true),
            Some(RedrawRequest::NextFrame)
        );
        assert!(anim.trail().is_some());

        // Losing focus mid-trail snaps the trail and schedules no further frames.
        let mut jumped_again = sample_frame();
        jumped_again.rect = Some(Rectangle::new(Point::new(400.0, 320.0), Size::new(8.0, 16.0)));
        let t2 = t1 + Duration::from_millis(16);
        assert_eq!(
            anim.step(t2, jumped_again, CursorAnimation::Full, false),
            None
        );
        assert!(anim.trail().is_none());
    }
}
