//! One linked device: compositor events in, HID reports and "give it back" out.
//!
//! Pure state machine (time comes in as an argument), so every rule is tested
//! without a device:
//!
//! - **Parked**: between visits the Android pointer waits in the corner of the
//!   edge that faces the desktop, pushed there by a report much larger than the
//!   screen ("slam"). Its position is then exact, whatever the estimate said.
//! - **Enter**: one report moves it along that edge to where the desktop
//!   pointer left. Sent at least [`PLACE_GAP`] after the slam, so Android has
//!   forgotten the velocity and does not accelerate it: the placement is exact.
//! - **Visit**: raw desktop motion is coalesced to one report per
//!   [`MIN_REPORT_GAP`], replayed on the estimator, and pushing past the facing
//!   edge by `resist` px (no button held) returns control at the same height.
//! - **Leave**: every button and key is released on the device, the pointer is
//!   slammed back into the corner, and the keyboard device is dropped later.

use std::time::Duration;

use crate::hid::{KeyboardReport, MouseReport, mouse_button_bit};
use crate::keymap::KeyState;
use crate::pointer::{AccelParams, Estimator};
use crate::wire::Edge;

/// At most one mouse report per 4 ms (250 Hz): reports bunched by the USB link
/// would otherwise show Android a speed the hand never had.
pub const MIN_REPORT_GAP: Duration = Duration::from_millis(4);
/// Placement waits this long after the previous report (Android: 40 ms gap).
pub const PLACE_GAP: Duration = Duration::from_millis(45);
/// Continuous (touchpad) scrolling: px per wheel detent.
pub const PX_PER_DETENT: f32 = 20.0;
/// Far larger than any screen, still a valid 16-bit report.
const SLAM: i16 = -32767;

#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Mouse(MouseReport),
    Keyboard(KeyboardReport),
    /// The keyboard HID device must exist from now on.
    KeyboardUp,
    /// The keyboard may go away (after a grace period, decided by the caller).
    KeyboardIdle,
    /// Give the desktop its pointer back at `frac` along the edge.
    Return { frac: f32 },
}

#[derive(Debug, Clone)]
pub struct LinkParams {
    /// Edge of the desktop output the device sits beyond.
    pub edge: Edge,
    pub width: u32,
    pub height: u32,
    /// Px pushed past the device edge before control returns.
    pub resist: f32,
    pub accel: AccelParams,
}

#[derive(Debug)]
pub struct Controller {
    p: LinkParams,
    est: Estimator,
    visiting: bool,
    /// Placement waiting for [`PLACE_GAP`]: target along the edge, in px.
    place: Option<f32>,
    buttons: u8,
    keys: KeyState,
    keyboard_up: bool,
    acc: (f32, f32),
    wheel: (f32, f32),
    pressure: f32,
    last_report: Option<Duration>,
    returned: bool,
}

fn clamp_i16(v: f32) -> i16 {
    v.round().clamp(-32767.0, 32767.0) as i16
}

impl Controller {
    pub fn new(p: LinkParams) -> Self {
        let est = Estimator::new(p.accel, p.width, p.height);
        Self {
            p,
            est,
            visiting: false,
            place: None,
            buttons: 0,
            keys: KeyState::default(),
            keyboard_up: false,
            acc: (0.0, 0.0),
            wheel: (0.0, 0.0),
            pressure: 0.0,
            last_report: None,
            returned: false,
        }
    }

    pub fn visiting(&self) -> bool {
        self.visiting
    }

    pub fn estimate(&self) -> (f32, f32) {
        (self.est.x, self.est.y)
    }

    fn facing(&self) -> Edge {
        self.p.edge.facing()
    }

    /// The device screen changed size (rotation): applies from the next visit.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.p.width = width;
        self.p.height = height;
        if !self.visiting {
            self.est.resize(width, height);
        }
    }

    fn mouse(&mut self, now: Duration, dx: i16, dy: i16, wheel: i8, pan: i8) -> Out {
        self.last_report = Some(now);
        Out::Mouse(MouseReport {
            buttons: self.buttons,
            dx,
            dy,
            wheel,
            pan,
        })
    }

    /// Pushes the pointer into the corner of the facing edge (top or left end).
    fn slam(&mut self, now: Duration) -> Out {
        let (sx, sy) = match self.facing() {
            Edge::Left => (SLAM, SLAM),
            Edge::Right => (-SLAM, SLAM),
            Edge::Top => (SLAM, SLAM),
            Edge::Bottom => (SLAM, -SLAM),
        };
        self.est.resize(self.p.width, self.p.height);
        self.est.slammed(now, self.facing());
        self.mouse(now, sx, sy, 0, 0)
    }

    /// The device just got its mouse: park the pointer.
    pub fn connected(&mut self, now: Duration) -> Vec<Out> {
        vec![self.slam(now)]
    }

    pub fn enter(&mut self, frac: f32, now: Duration) -> Vec<Out> {
        let mut out = Vec::new();
        if !self.keyboard_up {
            self.keyboard_up = true;
            out.push(Out::KeyboardUp);
        }
        if self.visiting {
            return out;
        }
        self.visiting = true;
        self.returned = false;
        self.pressure = 0.0;
        self.acc = (0.0, 0.0);
        self.wheel = (0.0, 0.0);
        let len = self.est.len_along(self.facing());
        let frac = if frac.is_finite() { frac.clamp(0.0, 1.0) } else { 0.5 };
        self.place = Some(frac * (len - 1.0));
        out.extend(self.tick(now));
        out
    }

    /// When the caller must call [`Self::tick`] again, if anything waits.
    pub fn deadline(&self) -> Option<Duration> {
        let last = self.last_report.unwrap_or_default();
        if self.place.is_some() {
            return Some(last + PLACE_GAP);
        }
        if self.visiting && (self.acc.0.abs() >= 1.0 || self.acc.1.abs() >= 1.0) {
            return Some(last + MIN_REPORT_GAP);
        }
        None
    }

    fn flush_motion(&mut self, now: Duration) -> Vec<Out> {
        // Truncated, the remainder carries: nothing below a whole px is sent.
        let dx = self.acc.0.trunc().clamp(-32767.0, 32767.0) as i16;
        let dy = self.acc.1.trunc().clamp(-32767.0, 32767.0) as i16;
        if dx == 0 && dy == 0 {
            return Vec::new();
        }
        self.acc.0 -= dx as f32;
        self.acc.1 -= dy as f32;
        let over = self.est.apply(now, dx as i32, dy as i32);
        let mut out = vec![self.mouse(now, dx, dy, 0, 0)];
        let facing = self.facing();
        let past = over.past(facing);
        let toward = match facing {
            Edge::Left => dx < 0,
            Edge::Right => dx > 0,
            Edge::Top => dy < 0,
            Edge::Bottom => dy > 0,
        };
        if past > 0.0 && toward {
            self.pressure += past;
        } else if !toward && (dx != 0 || dy != 0) {
            // Sliding along the edge keeps the pressure; moving away clears it.
            let along = if facing.is_vertical() { dx == 0 } else { dy == 0 };
            if !along {
                self.pressure = 0.0;
            }
        }
        if self.pressure >= self.p.resist && self.buttons == 0 && !self.returned {
            self.returned = true;
            out.push(Out::Return {
                frac: self.est.frac_along(facing),
            });
        }
        out
    }

    /// Sends what waited for its time: the placement, or coalesced motion.
    pub fn tick(&mut self, now: Duration) -> Vec<Out> {
        if let Some(target) = self.place {
            let last = self.last_report.unwrap_or_default();
            if self.last_report.is_some() && now < last + PLACE_GAP {
                return Vec::new();
            }
            self.place = None;
            let along = clamp_i16(target / self.p.accel.scale);
            let (dx, dy) = if self.facing().is_vertical() {
                (0, along)
            } else {
                (along, 0)
            };
            self.est.apply(now, dx as i32, dy as i32);
            let out = vec![self.mouse(now, dx, dy, 0, 0)];
            return out;
        }
        if !self.visiting {
            return Vec::new();
        }
        if let Some(last) = self.last_report
            && now < last + MIN_REPORT_GAP
        {
            return Vec::new();
        }
        self.flush_motion(now)
    }

    /// Raw (unaccelerated) desktop motion: Android applies its own curve, as
    /// for a mouse plugged into it.
    pub fn motion(&mut self, ux: f32, uy: f32, now: Duration) -> Vec<Out> {
        if !self.visiting {
            return Vec::new();
        }
        self.acc.0 += ux;
        self.acc.1 += uy;
        self.tick(now)
    }

    /// Pending motion goes out first, whatever the coalescing gap says.
    fn flush_now(&mut self, now: Duration) -> Vec<Out> {
        if self.place.is_some() {
            // Still waiting to place: the click would land in the wrong spot.
            // Place now; the 45 ms rule only costs accuracy on a re-entry this fast.
            let saved = self.last_report.take();
            let out = self.tick(now);
            if out.is_empty() {
                self.last_report = saved;
            }
            return out;
        }
        self.flush_motion(now)
    }

    pub fn button(&mut self, code: u32, pressed: bool, now: Duration) -> Vec<Out> {
        if !self.visiting {
            return Vec::new();
        }
        let Some(bit) = mouse_button_bit(code) else {
            return Vec::new();
        };
        let mut out = self.flush_now(now);
        let before = self.buttons;
        if pressed {
            self.buttons |= bit;
        } else {
            self.buttons &= !bit;
        }
        if before != self.buttons {
            out.push(self.mouse(now, 0, 0, 0, 0));
        }
        out
    }

    /// Wayland axis values: `v120` per wheel detent, or px for touchpads.
    pub fn axis(&mut self, v120: (f32, f32), px: (f32, f32), now: Duration) -> Vec<Out> {
        if !self.visiting {
            return Vec::new();
        }
        let mut out = self.flush_now(now);
        let step = |v: f32, p: f32| if v != 0.0 { v } else { p * 120.0 / PX_PER_DETENT };
        self.wheel.0 += step(v120.0, px.0);
        self.wheel.1 += step(v120.1, px.1);
        let dx = (self.wheel.0 / 120.0).trunc().clamp(-127.0, 127.0);
        let dy = (self.wheel.1 / 120.0).trunc().clamp(-127.0, 127.0);
        self.wheel.0 -= dx * 120.0;
        self.wheel.1 -= dy * 120.0;
        if dx != 0.0 || dy != 0.0 {
            // HID wheel is positive up, Wayland positive down; pan agrees (right).
            out.push(self.mouse(now, 0, 0, -dy as i8, dx as i8));
        }
        out
    }

    pub fn key(&mut self, code: u32, pressed: bool) -> Vec<Out> {
        if !self.visiting {
            return Vec::new();
        }
        self.keys
            .apply(code, pressed)
            .map(Out::Keyboard)
            .into_iter()
            .collect()
    }

    /// The compositor took control back (for any reason).
    pub fn leave(&mut self, now: Duration) -> Vec<Out> {
        let mut out = Vec::new();
        if !self.visiting {
            return out;
        }
        self.visiting = false;
        self.place = None;
        self.acc = (0.0, 0.0);
        if self.keys.any_down() {
            self.keys.clear();
            out.push(Out::Keyboard(KeyboardReport::default()));
        }
        if self.buttons != 0 {
            self.buttons = 0;
            out.push(self.mouse(now, 0, 0, 0, 0));
        }
        out.push(self.slam(now));
        if self.keyboard_up {
            out.push(Out::KeyboardIdle);
        }
        out
    }

    /// The caller dropped the keyboard device after the grace period.
    pub fn keyboard_gone(&mut self) {
        self.keyboard_up = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    fn tablet_right_of_desktop() -> Controller {
        Controller::new(LinkParams {
            edge: Edge::Right,
            width: 2560,
            height: 1600,
            resist: 24.0,
            accel: AccelParams::default(),
        })
    }

    fn mice(out: &[Out]) -> Vec<MouseReport> {
        out.iter()
            .filter_map(|o| match o {
                Out::Mouse(m) => Some(*m),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn connect_parks_in_the_corner_and_enter_places_without_acceleration() {
        let mut c = tablet_right_of_desktop();
        let park = mice(&c.connected(ms(0)));
        assert_eq!(park.len(), 1);
        assert_eq!((park[0].dx, park[0].dy), (-32767, -32767));

        // Entering 10 ms later: the placement waits for the 45 ms gap.
        let out = c.enter(0.5, ms(10));
        assert_eq!(out, vec![Out::KeyboardUp]);
        assert_eq!(c.deadline(), Some(ms(45)));
        // Motion meanwhile only accumulates.
        assert!(mice(&c.motion(5.0, 0.0, ms(20))).is_empty());
        let placed = mice(&c.tick(ms(45)));
        assert_eq!(placed.len(), 1);
        assert_eq!((placed[0].dx, placed[0].dy), (0, 800));
        assert_eq!(c.estimate(), (0.0, 800.0));
        // The waiting motion goes out 4 ms later.
        let moved = mice(&c.tick(ms(49)));
        assert_eq!((moved[0].dx, moved[0].dy), (5, 0));
    }

    #[test]
    fn a_fraction_that_is_not_a_number_places_in_the_middle() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        c.enter(f32::NAN, ms(100));
        assert_eq!(c.estimate(), (0.0, 800.0));
    }

    #[test]
    fn motion_is_coalesced_to_one_report_per_4_ms() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        c.enter(0.0, ms(100));
        let a = mice(&c.motion(1.0, 0.0, ms(200)));
        assert_eq!(a.len(), 1);
        assert!(mice(&c.motion(1.0, 0.0, ms(201))).is_empty());
        assert!(mice(&c.motion(1.5, 0.25, ms(202))).is_empty());
        assert_eq!(c.deadline(), Some(ms(204)));
        let b = mice(&c.tick(ms(204)));
        // 2.5 px goes out as 2, the half carries.
        assert_eq!((b[0].dx, b[0].dy), (2, 0));
        assert_eq!(c.deadline(), None);
    }

    #[test]
    fn pushing_back_past_the_facing_edge_returns_at_the_same_height() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        c.enter(0.25, ms(100));
        let y = c.estimate().1;
        assert_eq!(y, 400.0); // 0.25 × 1599, rounded
        // Slowly right 30 px, then back left 30 px: inside, no return.
        let mut t = 200;
        for dx in [10.0, 10.0, 10.0, -10.0, -10.0, -10.0] {
            let out = c.motion(dx, 0.0, ms(t));
            assert!(!out.iter().any(|o| matches!(o, Out::Return { .. })));
            t += 16;
        }
        // Keep pushing left against the edge: 24 px of pressure returns.
        let mut ret = None;
        for _ in 0..10 {
            for o in c.motion(-4.0, 0.0, ms(t)) {
                if let Out::Return { frac } = o {
                    ret = Some(frac);
                }
            }
            t += 16;
        }
        let frac = ret.expect("returned");
        assert!((frac - 0.25).abs() < 0.001, "{frac}");
        // Only once.
        assert!(
            !c.motion(-4.0, 0.0, ms(t + 16))
                .iter()
                .any(|o| matches!(o, Out::Return { .. }))
        );
    }

    #[test]
    fn no_return_while_a_button_is_held() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        c.enter(0.5, ms(100));
        c.button(0x110, true, ms(150));
        let mut t = 200;
        for _ in 0..20 {
            let out = c.motion(-8.0, 0.0, ms(t));
            assert!(!out.iter().any(|o| matches!(o, Out::Return { .. })));
            t += 16;
        }
        let up = c.button(0x110, false, ms(t));
        assert_eq!(mice(&up).last().unwrap().buttons, 0);
        let out = c.motion(-8.0, 0.0, ms(t + 16));
        assert!(out.iter().any(|o| matches!(o, Out::Return { .. })));
    }

    #[test]
    fn leave_releases_everything_and_parks_again() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        c.enter(0.5, ms(100));
        c.key(29, true);
        let k = c.key(30, true);
        assert_eq!(k, vec![Out::Keyboard(KeyboardReport {
            modifiers: 1,
            keys: [4, 0, 0, 0, 0, 0]
        })]);
        c.button(0x111, true, ms(150));
        let out = c.leave(ms(200));
        assert_eq!(out[0], Out::Keyboard(KeyboardReport::default()));
        let m = mice(&out);
        assert_eq!(m[0].buttons, 0);
        assert_eq!((m[1].dx, m[1].dy), (-32767, -32767));
        assert_eq!(out.last(), Some(&Out::KeyboardIdle));
        // Nothing reaches the device while the desktop has control.
        assert!(c.key(30, true).is_empty());
        assert!(c.motion(5.0, 5.0, ms(300)).is_empty());
        assert!(c.button(0x110, true, ms(300)).is_empty());
        // A quick second visit keeps the keyboard device.
        let again = c.enter(0.5, ms(220));
        assert!(!again.contains(&Out::KeyboardUp));
    }

    #[test]
    fn wheel_and_touchpad_scrolling_become_detents() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        c.enter(0.5, ms(100));
        let w = mice(&c.axis((0.0, 120.0), (0.0, 15.0), ms(200)));
        assert_eq!((w[0].wheel, w[0].pan), (-1, 0));
        // Hi-res wheels: half detents add up.
        assert!(mice(&c.axis((0.0, -60.0), (0.0, 0.0), ms(210))).is_empty());
        let w = mice(&c.axis((0.0, -60.0), (0.0, 0.0), ms(220)));
        assert_eq!(w[0].wheel, 1);
        // Touchpad: 20 px per detent.
        let w = mice(&c.axis((0.0, 0.0), (45.0, 0.0), ms(230)));
        assert_eq!(w[0].pan, 2);
    }

    #[test]
    fn devices_on_other_sides_slam_toward_their_facing_edge() {
        for (edge, slam, place) in [
            (Edge::Left, (32767, -32767), (0, 800)),
            (Edge::Top, (-32767, 32767), (1280, 0)),
            (Edge::Bottom, (-32767, -32767), (1280, 0)),
        ] {
            let mut c = Controller::new(LinkParams {
                edge,
                width: 2560,
                height: 1600,
                resist: 24.0,
                accel: AccelParams::default(),
            });
            let s = mice(&c.connected(ms(0)));
            assert_eq!((s[0].dx, s[0].dy), slam, "{edge:?}");
            let p = mice(&c.enter(0.5, ms(100)));
            assert_eq!((p[0].dx, p[0].dy), place, "{edge:?}");
        }
    }
}
