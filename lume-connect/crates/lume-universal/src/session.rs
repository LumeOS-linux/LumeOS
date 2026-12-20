//! One linked device: compositor events in, HID reports and "give it back" out.
//!
//! Pure state machine (time comes in as an argument), so every rule is tested
//! without a device:
//!
//! - **Parked**: between visits the Android pointer waits in the corner of the
//!   edge that faces the desktop, pushed there by a report much larger than the
//!   screen ("slam"). Its position is then exact, whatever the estimate said.
//! - **Enter**: the pointer is slammed into the corner again (a touch or the
//!   screen going off may have moved it since), and [`PLACE_GAP`] later one
//!   report moves it along the edge to where the desktop pointer left. By then
//!   Android has forgotten the slam's velocity and does not accelerate the
//!   placement: it is exact. Clicks and scrolls meanwhile wait for it.
//! - **Visit**: raw desktop motion is coalesced to one report per
//!   [`MIN_REPORT_GAP`] and replayed on the estimator. Pushing past the facing
//!   edge by `resist` px (no button held) first slams the pointer against that
//!   edge, along the normal only: if the estimate had drifted, the pointer is
//!   now where the estimate says, still at the same height. Pushing `resist`
//!   px more returns control at that height.
//! - **Leave**: every button and key is released on the device, the pointer is
//!   slammed back into the corner, and the keyboard device is dropped later.

use std::time::Duration;

use crate::hid::{KeyboardReport, MouseReport, mouse_button_bit};
use crate::keymap::KeyState;
use crate::pointer::{AccelParams, Estimator, STOPPED_GAP};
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
    /// The pointer was slammed against the facing edge in this push.
    checked: bool,
    /// Motion waits until then after that check: the slam's speed must be
    /// forgotten by Android (and the estimate) before the push goes on.
    hold: Option<Duration>,
    last_report: Option<Duration>,
    returned: bool,
    /// Buttons and wheel steps that came before the placement.
    deferred: Vec<Deferred>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Deferred {
    Button(u8, bool),
    Wheel(i8, i8),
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
            checked: false,
            hold: None,
            last_report: None,
            returned: false,
            deferred: Vec::new(),
        }
    }

    pub fn visiting(&self) -> bool {
        self.visiting
    }

    pub fn size(&self) -> (u32, u32) {
        (self.p.width, self.p.height)
    }

    pub fn estimate(&self) -> (f32, f32) {
        (self.est.x, self.est.y)
    }

    fn facing(&self) -> Edge {
        self.p.edge.facing()
    }

    /// The device screen changed size (rotation). During a visit the pointer
    /// is parked and placed again at the same fraction of the edge.
    pub fn resize(&mut self, width: u32, height: u32, now: Duration) -> Vec<Out> {
        if (self.p.width, self.p.height) == (width, height) {
            return Vec::new();
        }
        self.p.width = width;
        self.p.height = height;
        if !self.visiting || self.returned {
            self.est.resize(width, height);
            return Vec::new();
        }
        let frac = self.place_frac();
        let out = vec![self.slam(now)];
        self.place = Some(frac * (self.est.len_along(self.facing()) - 1.0));
        out
    }

    /// Fraction along the facing edge the pointer is at (or will be placed at).
    fn place_frac(&self) -> f32 {
        let len = self.est.len_along(self.facing());
        match self.place {
            Some(at) => (at / (len - 1.0).max(1.0)).clamp(0.0, 1.0),
            None => self.est.frac_along(self.facing()),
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
    /// Replayed on the estimator like any report, so the speed Android
    /// computes from it is the one the estimate uses.
    fn slam(&mut self, now: Duration) -> Out {
        let (sx, sy) = match self.facing() {
            Edge::Left => (SLAM, SLAM),
            Edge::Right => (-SLAM, SLAM),
            Edge::Top => (SLAM, SLAM),
            Edge::Bottom => (SLAM, -SLAM),
        };
        self.est.resize(self.p.width, self.p.height);
        self.est.apply(now, sx as i32, sy as i32);
        self.mouse(now, sx, sy, 0, 0)
    }

    /// Pushes the pointer against the facing edge along its normal only: the
    /// position across the edge becomes exact, the one along it is kept.
    fn slam_normal(&mut self, now: Duration) -> Out {
        let (sx, sy) = match self.facing() {
            Edge::Left => (SLAM, 0),
            Edge::Right => (-SLAM, 0),
            Edge::Top => (0, SLAM),
            Edge::Bottom => (0, -SLAM),
        };
        self.est.apply(now, sx as i32, sy as i32);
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
        self.checked = false;
        self.hold = None;
        self.acc = (0.0, 0.0);
        self.wheel = (0.0, 0.0);
        self.deferred.clear();
        // Parked again whatever happened to the pointer since the last visit.
        out.push(self.slam(now));
        let len = self.est.len_along(self.facing());
        let frac = if frac.is_finite() { frac.clamp(0.0, 1.0) } else { 0.5 };
        self.place = Some(frac * (len - 1.0));
        out
    }

    /// When the caller must call [`Self::tick`] again, if anything waits.
    pub fn deadline(&self) -> Option<Duration> {
        let last = self.last_report.unwrap_or_default();
        if self.place.is_some() {
            return Some(last + PLACE_GAP);
        }
        if self.visiting
            && (self.acc.0.abs() >= 1.0 || self.acc.1.abs() >= 1.0 || !self.deferred.is_empty())
        {
            return Some(self.hold.unwrap_or_default().max(last + MIN_REPORT_GAP));
        }
        None
    }

    fn flush_motion(&mut self, now: Duration) -> Vec<Out> {
        if self.hold.is_some_and(|h| now < h) {
            return Vec::new();
        }
        self.hold = None;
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
                self.checked = false;
            }
        }
        if self.pressure >= self.p.resist && self.buttons == 0 && !self.returned {
            if !self.checked {
                // First make sure the pointer really is on the edge: a drifted
                // estimate must not hand control back from mid-screen.
                self.checked = true;
                self.pressure = 0.0;
                out.push(self.slam_normal(now));
                // A pause Android's velocity tracker takes for a stop: the next
                // report is not accelerated by the slam, so a few px of the same
                // gesture cannot return at once (R7).
                self.hold = Some(now + STOPPED_GAP);
            } else {
                self.returned = true;
                out.push(Out::Return {
                    frac: self.est.frac_along(facing),
                });
            }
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
        let mut out = self.flush_motion(now);
        for d in std::mem::take(&mut self.deferred) {
            match d {
                Deferred::Button(bit, pressed) => {
                    if let Some(o) = self.set_button(bit, pressed, now) {
                        out.push(o);
                    }
                }
                Deferred::Wheel(wheel, pan) => out.push(self.mouse(now, 0, 0, wheel, pan)),
            }
        }
        out
    }

    fn set_button(&mut self, bit: u8, pressed: bool, now: Duration) -> Option<Out> {
        let before = self.buttons;
        if pressed {
            self.buttons |= bit;
        } else {
            self.buttons &= !bit;
        }
        (before != self.buttons).then(|| self.mouse(now, 0, 0, 0, 0))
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

    /// Before the placement nothing may click or scroll: it would land where
    /// the pointer was parked. Such events wait in order (`true`).
    fn defer(&mut self, d: Deferred) -> bool {
        if self.place.is_some() || !self.deferred.is_empty() {
            self.deferred.push(d);
            true
        } else {
            false
        }
    }

    pub fn button(&mut self, code: u32, pressed: bool, now: Duration) -> Vec<Out> {
        if !self.visiting {
            return Vec::new();
        }
        let Some(bit) = mouse_button_bit(code) else {
            return Vec::new();
        };
        if self.defer(Deferred::Button(bit, pressed)) {
            return Vec::new();
        }
        // Pending motion goes out first, whatever the coalescing gap says.
        let mut out = self.flush_motion(now);
        out.extend(self.set_button(bit, pressed, now));
        out
    }

    /// Wayland axis values: `v120` per wheel detent, or px for touchpads.
    pub fn axis(&mut self, v120: (f32, f32), px: (f32, f32), now: Duration) -> Vec<Out> {
        if !self.visiting {
            return Vec::new();
        }
        let step = |v: f32, p: f32| if v != 0.0 { v } else { p * 120.0 / PX_PER_DETENT };
        self.wheel.0 += step(v120.0, px.0);
        self.wheel.1 += step(v120.1, px.1);
        let dx = (self.wheel.0 / 120.0).trunc().clamp(-127.0, 127.0);
        let dy = (self.wheel.1 / 120.0).trunc().clamp(-127.0, 127.0);
        self.wheel.0 -= dx * 120.0;
        self.wheel.1 -= dy * 120.0;
        if dx == 0.0 && dy == 0.0 {
            return Vec::new();
        }
        // HID wheel is positive up, Wayland positive down; pan agrees (right).
        let (wheel, pan) = (-dy as i8, dx as i8);
        if self.defer(Deferred::Wheel(wheel, pan)) {
            return Vec::new();
        }
        let mut out = self.flush_motion(now);
        out.push(self.mouse(now, 0, 0, wheel, pan));
        out
    }

    pub fn key(&mut self, code: u32, pressed: bool) -> Vec<Out> {
        if !self.visiting {
            return Vec::new();
        }
        let mut out = Vec::new();
        if !self.keyboard_up {
            // The keyboard device went away during the visit: ask again.
            self.keyboard_up = true;
            out.push(Out::KeyboardUp);
        }
        out.extend(self.keys.apply(code, pressed).map(Out::Keyboard));
        out
    }

    /// The compositor took control back (for any reason).
    pub fn leave(&mut self, now: Duration) -> Vec<Out> {
        let mut out = Vec::new();
        if !self.visiting {
            return out;
        }
        self.visiting = false;
        self.place = None;
        self.deferred.clear();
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

    /// Enters at `t` and lets the placement go out ([`PLACE_GAP`] later).
    fn entered(c: &mut Controller, frac: f32, t: u64) {
        c.enter(frac, ms(t));
        let placed = mice(&c.tick(ms(t + 45)));
        assert_eq!(placed.len(), 1, "placement");
    }

    fn is_return(o: &Out) -> bool {
        matches!(o, Out::Return { .. })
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

        // Entering parks it again (a touch may have moved it), and the
        // placement waits for the 45 ms gap after that.
        let out = c.enter(0.5, ms(10));
        assert_eq!(out[0], Out::KeyboardUp);
        let park = mice(&out);
        assert_eq!(park.len(), 1);
        assert_eq!((park[0].dx, park[0].dy), (-32767, -32767));
        assert_eq!(c.deadline(), Some(ms(55)));
        // Motion meanwhile only accumulates.
        assert!(mice(&c.motion(5.0, 0.0, ms(20))).is_empty());
        assert!(mice(&c.tick(ms(54))).is_empty());
        let placed = mice(&c.tick(ms(55)));
        assert_eq!(placed.len(), 1);
        assert_eq!((placed[0].dx, placed[0].dy), (0, 800));
        assert_eq!(c.estimate(), (0.0, 800.0));
        // The waiting motion goes out 4 ms later.
        let moved = mice(&c.tick(ms(59)));
        assert_eq!((moved[0].dx, moved[0].dy), (5, 0));
    }

    #[test]
    fn a_fraction_that_is_not_a_number_places_in_the_middle() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, f32::NAN, 100);
        assert_eq!(c.estimate(), (0.0, 800.0));
    }

    #[test]
    fn motion_is_coalesced_to_one_report_per_4_ms() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.0, 100);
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
        entered(&mut c, 0.25, 100);
        let y = c.estimate().1;
        assert_eq!(y, 400.0); // 0.25 × 1599, rounded
        // Slowly right 30 px, then back left 30 px: inside, no return.
        let mut t = 200;
        for dx in [10.0, 10.0, 10.0, -10.0, -10.0, -10.0] {
            let out = c.motion(dx, 0.0, ms(t));
            assert!(!out.iter().any(|o| matches!(o, Out::Return { .. })));
            t += 16;
        }
        // Keep pushing left against the edge: 24 px of pressure first slams
        // the pointer against the edge (normal only), 24 px more return.
        let mut ret = None;
        let mut checks = Vec::new();
        let mut pushed = 0;
        for _ in 0..20 {
            for o in c.motion(-4.0, 0.0, ms(t)) {
                match o {
                    Out::Return { frac } if ret.is_none() => ret = Some((frac, pushed)),
                    Out::Mouse(m) if m.dx == -32767 => checks.push(pushed),
                    _ => {}
                }
            }
            pushed += 4;
            t += 16;
        }
        assert_eq!(checks.len(), 1, "one check: {checks:?}");
        assert!(checks[0] >= 20 && checks[0] <= 24, "at 24 px of push: {checks:?}");
        let (frac, at) = ret.expect("returned");
        // Motion waits 40 ms after the check, so the slam's speed is forgotten
        // (by Android and the estimate): 24 px more of new push are needed.
        assert!(at >= checks[0] + 24 && at <= checks[0] + 32, "{at}");
        // The check kept the height.
        assert_eq!(c.estimate().1, y);
        assert!((frac - 0.25).abs() < 0.001, "{frac}");
        // Only once.
        assert!(
            !c.motion(-4.0, 0.0, ms(t + 16))
                .iter()
                .any(|o| matches!(o, Out::Return { .. }))
        );
    }

    // R7: an estimate that drifted to the edge while the pointer is mid-screen.
    // The check slams it there; the same gesture going on a few px must not
    // hand control back at once.
    #[test]
    fn the_edge_check_does_not_return_in_the_same_flick() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        let mut t = 200;
        let mut checked_at = None;
        while checked_at.is_none() && t < 2000 {
            let out = c.motion(-4.0, 0.0, ms(t));
            assert!(!out.iter().any(is_return));
            if mice(&out).iter().any(|m| m.dx == -32767) {
                checked_at = Some(t);
            }
            t += 16;
        }
        let at = checked_at.expect("checked");
        // 8 px 10 ms later: held, nothing goes out, no return.
        let out = c.motion(-8.0, 0.0, ms(at + 10));
        assert!(mice(&out).is_empty() && !out.iter().any(is_return), "{out:?}");
        assert_eq!(c.deadline(), Some(ms(at) + STOPPED_GAP));
        // After the pause: one report at the plain gain, still no return.
        let out = c.tick(ms(at) + STOPPED_GAP);
        let m = mice(&out);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].dx, -8);
        assert!(!out.iter().any(is_return));
        assert_eq!(c.estimate().0, 0.0);
    }

    #[test]
    fn no_return_while_a_button_is_held() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        c.button(0x110, true, ms(150));
        let mut t = 200;
        for _ in 0..20 {
            let out = c.motion(-8.0, 0.0, ms(t));
            assert!(!out.iter().any(is_return));
            t += 16;
        }
        let up = c.button(0x110, false, ms(t));
        assert_eq!(mice(&up).last().unwrap().buttons, 0);
        // Released: the next push checks the edge, the one after returns.
        let out = c.motion(-8.0, 0.0, ms(t + 16));
        assert!(mice(&out).iter().any(|m| m.dx == -32767));
        assert!(!out.iter().any(is_return));
        let mut back = false;
        for i in 2..6 {
            back |= c.motion(-8.0, 0.0, ms(t + 16 * i)).iter().any(is_return);
        }
        assert!(back);
    }

    #[test]
    fn leave_releases_everything_and_parks_again() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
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
        entered(&mut c, 0.5, 100);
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
            let again = mice(&c.enter(0.5, ms(100)));
            assert_eq!((again[0].dx, again[0].dy), slam, "{edge:?}");
            let p = mice(&c.tick(ms(145)));
            assert_eq!((p[0].dx, p[0].dy), place, "{edge:?}");
        }
    }

    #[test]
    fn a_click_before_the_placement_waits_for_it() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        c.enter(0.5, ms(100));
        // Re-entered and clicked at once: nothing lands on the parked pointer,
        // and the placement is not rushed into the slam's velocity.
        assert!(c.button(0x110, true, ms(110)).is_empty());
        assert!(c.axis((0.0, 120.0), (0.0, 0.0), ms(112)).is_empty());
        assert!(c.button(0x110, false, ms(115)).is_empty());
        assert!(mice(&c.tick(ms(140))).is_empty());
        let placed = mice(&c.tick(ms(145)));
        assert_eq!((placed[0].dx, placed[0].dy, placed[0].buttons), (0, 800, 0));
        assert_eq!(c.deadline(), Some(ms(149)));
        let after = mice(&c.tick(ms(149)));
        let seen: Vec<_> = after.iter().map(|m| (m.buttons, m.wheel)).collect();
        assert_eq!(seen, vec![(1, 0), (1, -1), (0, 0)]);
        assert_eq!(c.deadline(), None);
    }

    #[test]
    fn a_rotation_during_a_visit_parks_and_places_again() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.25, 100);
        assert!(c.resize(2560, 1600, ms(200)).is_empty(), "same size");
        let park = mice(&c.resize(1600, 2560, ms(200)));
        assert_eq!((park[0].dx, park[0].dy), (-32767, -32767));
        let placed = mice(&c.tick(ms(245)));
        // A quarter of the way down the (now longer) edge.
        assert_eq!((placed[0].dx, placed[0].dy), (0, 640));
        assert_eq!(c.estimate(), (0.0, 640.0));
    }

    #[test]
    fn a_keyboard_that_went_away_is_asked_for_again() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        c.keyboard_gone();
        let out = c.key(30, true);
        assert_eq!(out[0], Out::KeyboardUp);
        assert!(matches!(out[1], Out::Keyboard(_)));
        assert!(!c.key(30, false).contains(&Out::KeyboardUp));
    }
}
