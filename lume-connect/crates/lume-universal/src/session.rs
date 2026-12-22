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
//!   [`MIN_REPORT_GAP`] and replayed on the estimator. Reaching past the
//!   facing edge (no button held) first slams the pointer against that edge,
//!   along the normal only: if the estimate had drifted, the pointer is now
//!   where the estimate says, still at the same height. Control returns at
//!   that height only for a deliberate push ([`PushRule`]): hand motion past
//!   the edge, never Android's accelerated px, for long enough and without a
//!   pause. A drag crosses at `resist` px of push, with no wait.
//! - **Leave**: every button and key is released on the device, the pointer is
//!   slammed back into the corner, and the keyboard device is dropped later.
//! - **Carry**: the pointer brought files dragged on the desktop, held by a
//!   button pressed there. The device gets that button pressed only when it is
//!   ready to drag them ([`Controller::carry_press`]); its release is the drop
//!   ([`Out::Drop`]). Going back to the desktop with the button still held
//!   first has the device end its drag ([`Out::CancelCarry`]), then the button
//!   comes up there and the desktop drag goes on.
//! - **Bring**: the other way. A button held on the device and moved
//!   ([`GRAB_MOVE`]) may be an Android drag: the caller is told
//!   ([`Out::Grabbing`]) and puts a catcher on the facing edge. Once that
//!   catcher says the drag is over it ([`Controller::bring_over`]), pushing past
//!   the edge returns even with the button held: the catcher is asked to take
//!   the drop ([`Out::Bring`]), the button comes up on the device (the drop),
//!   and control returns with the button still down on the desktop, which
//!   drags the files there.

use std::time::Duration;

use crate::hid::{KeyboardReport, MouseReport, mouse_button_bit};
use crate::keymap::KeyState;
use crate::pointer::{AccelParams, Estimator};
use crate::wire::Edge;

/// At most one mouse report per 4 ms (250 Hz): reports bunched by the USB link
/// would otherwise show Android a speed the hand never had.
pub const MIN_REPORT_GAP: Duration = Duration::from_millis(4);
/// Silence before a report Android must not accelerate: its 40 ms stop gap
/// plus a margin for the USB link. On the tablet (getevent, 21/12) the gaps
/// arrived up to 2.5 ms shorter than sent; at 39 ms the slam's speed would
/// still count and the report be tripled.
pub const QUIET_GAP: Duration = Duration::from_millis(55);
/// Placement waits this long after the parking slam.
pub const PLACE_GAP: Duration = QUIET_GAP;
/// Continuous (touchpad) scrolling: px per wheel detent.
pub const PX_PER_DETENT: f32 = 20.0;
/// Far larger than any screen, still a valid 16-bit report.
const SLAM: i16 = -32767;
/// Device px from the facing edge beyond which the pointer is away from it
/// (the next time it reaches the edge is checked again).
const CHECK_AWAY: f32 = 16.0;
/// The answer to what is asked on entering comes within this.
const JUST_IN: Duration = Duration::from_millis(600);
/// Px moved with a button held before it counts as a drag on the device.
pub const GRAB_MOVE: f32 = 16.0;

#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Mouse(MouseReport),
    Keyboard(KeyboardReport),
    /// The keyboard HID device must exist from now on.
    KeyboardUp,
    /// The keyboard may go away (after a grace period, decided by the caller).
    KeyboardIdle,
    /// Give the desktop its pointer back through `link`, at `frac` along
    /// its edge.
    Return { link: u8, frac: f32 },
    /// The carried files were let go of. `on_device`: the device had been
    /// dragging them (the button came up there, it drops them); otherwise the
    /// caller delivers them.
    Drop { on_device: bool },
    /// The device must end its drag of the carried files now: the button is
    /// about to come up there and would drop them under the pointer.
    CancelCarry,
    /// A button held on the device moved: maybe an Android drag. Its catcher
    /// goes on the facing edge.
    Grabbing,
    /// The buttons of that drag came up on the device (no bring): the catcher
    /// goes.
    GrabOver,
    /// The drag over the catcher goes to the desktop, held by `button` (evdev
    /// code): the catcher must take the drop before the next report, which
    /// releases the button on the device. A [`Out::Return`] follows.
    Bring { button: u32 },
}

/// The push past the facing edge that takes control back to the desktop
/// (and, in the compositor, to the device): like the Dock's Soft barrier,
/// a push that starts once the pointer is on the edge, measured in hand
/// motion (raw px, before any acceleration), lasting at least `min` and
/// with no pause longer than `gap`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PushRule {
    pub px: f32,
    pub min: Duration,
    pub gap: Duration,
}

impl Default for PushRule {
    fn default() -> Self {
        Self {
            px: crate::config::DEFAULT_PUSH_PX as f32,
            min: Duration::from_millis(crate::config::DEFAULT_PUSH_MS as u64),
            gap: Duration::from_millis(crate::config::DEFAULT_PUSH_GAP_MS as u64),
        }
    }
}

/// One link of the device: its compositor id, the edge of the desktop
/// output it is on, and the raw px of push past the device's side facing
/// it that take a drag back (no wait).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Side {
    pub link: u8,
    pub edge: Edge,
    pub resist: f32,
}

impl Side {
    pub fn new(link: u8, edge: Edge, resist: f32) -> Self {
        Self { link, edge, resist }
    }
}

#[derive(Debug, Clone)]
pub struct LinkParams {
    /// The links the device sits beyond, each facing another side of the
    /// device (the configuration leaves out a second one on the same side):
    /// the pointer goes back through the link of the side it is pushed
    /// past, and stays on the device at a side with none.
    pub links: Vec<Side>,
    pub width: u32,
    pub height: u32,
    /// What takes the bare pointer back.
    pub push: PushRule,
    pub accel: AccelParams,
    /// The pointer on the device is ours: it is drawn where [`Controller::estimate`] says, so it
    /// is never parked, checked against an edge nor waited for (those only make up for Android's
    /// own pointer, which is guessed at).
    pub exact: bool,
}

#[derive(Debug)]
pub struct Controller {
    p: LinkParams,
    /// The link in use: the one the pointer came in through, or the one of
    /// the side it was last pushed past.
    cur: usize,
    /// The link the pointer came in by.
    entered: u8,
    est: Estimator,
    visiting: bool,
    /// Placement waiting for [`PLACE_GAP`]: target along the edge, in px.
    place: Option<f32>,
    buttons: u8,
    keys: KeyState,
    keyboard_up: bool,
    acc: (f32, f32),
    wheel: (f32, f32),
    /// Raw px a drag has been pushed past the facing edge.
    pressure: f32,
    /// The bare pointer's push: raw px, since when, last report in it.
    push: f32,
    push_since: Duration,
    push_last: Option<Duration>,
    /// The pointer was slammed against the facing edge since it came near.
    checked: bool,
    /// Motion waits until then after that check: the slam's speed must be
    /// forgotten by Android (and the estimate) before the push goes on.
    hold: Option<Duration>,
    last_report: Option<Duration>,
    /// When this visit began.
    entered_at: Duration,
    returned: bool,
    /// Buttons and wheel steps that came before the placement.
    deferred: Vec<Deferred>,
    carry: Option<Carry>,
    grab: Grab,
}

/// A press held on the device, which may be an Android drag.
#[derive(Debug, Default, Clone, Copy)]
struct Grab {
    /// Px moved since the press.
    moved: f32,
    /// [`Out::Grabbing`] went out for it.
    signaled: bool,
    /// Its catcher says the drag is over it: it may go to the desktop.
    over: bool,
}

/// evdev code of a HID button bit (the lowest one set).
fn code_of(buttons: u8) -> Option<u32> {
    let i = buttons.trailing_zeros() as usize;
    crate::hid::MOUSE_BUTTONS.get(i).copied()
}

/// A desktop drag that came along with the pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Carry {
    code: u32,
    bit: u8,
    /// The button is pressed on the device (its drag is on).
    on_device: bool,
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
            cur: 0,
            entered: 0,
            est,
            visiting: false,
            place: None,
            buttons: 0,
            keys: KeyState::default(),
            keyboard_up: false,
            acc: (0.0, 0.0),
            wheel: (0.0, 0.0),
            pressure: 0.0,
            push: 0.0,
            push_since: Duration::ZERO,
            push_last: None,
            checked: false,
            hold: None,
            last_report: None,
            entered_at: Duration::ZERO,
            returned: false,
            deferred: Vec::new(),
            carry: None,
            grab: Grab::default(),
        }
    }

    pub fn visiting(&self) -> bool {
        self.visiting
    }

    pub fn size(&self) -> (u32, u32) {
        (self.p.width, self.p.height)
    }

    #[cfg(test)]
    pub fn accel(&self) -> AccelParams {
        self.p.accel
    }

    pub fn estimate(&self) -> (f32, f32) {
        (self.est.x, self.est.y)
    }

    /// The link in use: (compositor id, edge of the desktop output).
    pub fn link(&self) -> (u8, Edge) {
        let s = self.side();
        (s.link, s.edge)
    }

    fn side(&self) -> Side {
        self.p
            .links
            .get(self.cur)
            .or(self.p.links.first())
            .copied()
            .unwrap_or(Side::new(0, Edge::Right, crate::config::MIN_RESIST as f32))
    }

    fn facing(&self) -> Edge {
        self.link().1.facing()
    }

    /// The link the pointer came in by in this visit.
    pub fn entered(&self) -> u8 {
        self.entered
    }

    /// The links changed (Settings): the one in use stays if it is still
    /// there, under its id.
    pub fn set_links(&mut self, links: Vec<Side>) {
        let id = self.link().0;
        self.cur = links.iter().position(|s| s.link == id).unwrap_or(0);
        self.p.links = links;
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
        if self.p.exact {
            self.est.resize(width, height);
            return vec![self.put(frac, now)];
        }
        self.park(frac, now)
    }

    /// Android's pointer speed changed. Just in, what went out so far was
    /// placed by the old one: placed again. Later the estimate holds up to
    /// here, and only what follows goes by the new speed: the pointer must
    /// not jump under the person who has just set it.
    pub fn set_accel(&mut self, accel: AccelParams, now: Duration) -> Vec<Out> {
        if self.p.accel == accel {
            return Vec::new();
        }
        let frac = self.place_frac();
        self.p.accel = accel;
        self.est.params = accel;
        if !self.visiting
            || self.returned
            || self.p.exact
            || self.buttons != 0
            || now.saturating_sub(self.entered_at) > JUST_IN
        {
            return Vec::new();
        }
        self.park(frac, now)
    }

    /// Into the corner, and from there to `frac` along the facing edge.
    fn park(&mut self, frac: f32, now: Duration) -> Vec<Out> {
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

    /// The pointer goes to `frac` along the facing edge at once (only where it is ours).
    fn put(&mut self, frac: f32, now: Duration) -> Out {
        let facing = self.facing();
        self.est.put(facing, frac);
        self.mouse(now, 0, 0, 0, 0)
    }

    /// The device just got its mouse: park the pointer.
    pub fn connected(&mut self, now: Duration) -> Vec<Out> {
        if self.p.exact {
            return Vec::new();
        }
        vec![self.slam(now)]
    }

    /// The pointer came in through `link` at `frac` along its edge.
    pub fn enter(&mut self, link: u8, frac: f32, now: Duration) -> Vec<Out> {
        let mut out = Vec::new();
        if !self.keyboard_up {
            self.keyboard_up = true;
            out.push(Out::KeyboardUp);
        }
        if self.visiting {
            return out;
        }
        self.visiting = true;
        if let Some(i) = self.p.links.iter().position(|s| s.link == link) {
            self.cur = i;
        }
        self.entered = link;
        self.entered_at = now;
        self.returned = false;
        self.clear_push();
        self.checked = false;
        self.hold = None;
        self.acc = (0.0, 0.0);
        self.wheel = (0.0, 0.0);
        self.deferred.clear();
        self.carry = None;
        self.grab = Grab::default();
        let frac = if frac.is_finite() { frac.clamp(0.0, 1.0) } else { 0.5 };
        if self.p.exact {
            out.push(self.put(frac, now));
            return out;
        }
        // Parked again whatever happened to the pointer since the last visit.
        out.push(self.slam(now));
        let len = self.est.len_along(self.facing());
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
        if self.hold.take().is_some() && self.carry.is_none() && !self.bringing() {
            // What came while the check settled is the rest of the motion
            // that brought the pointer to the edge (a flick dies out there):
            // toward the edge it is no push (R-F61 B4). A drag keeps it: it
            // crosses at once.
            match self.facing() {
                Edge::Left => self.acc.0 = self.acc.0.max(0.0),
                Edge::Right => self.acc.0 = self.acc.0.min(0.0),
                Edge::Top => self.acc.1 = self.acc.1.max(0.0),
                Edge::Bottom => self.acc.1 = self.acc.1.min(0.0),
            }
        }
        // Truncated, the remainder carries: nothing below a whole px is sent.
        let dx = self.acc.0.trunc().clamp(-32767.0, 32767.0) as i16;
        let dy = self.acc.1.trunc().clamp(-32767.0, 32767.0) as i16;
        if dx == 0 && dy == 0 {
            return Vec::new();
        }
        self.acc.0 -= dx as f32;
        self.acc.1 -= dy as f32;
        // Per side, indexed by `Edge as usize` (no allocation per report).
        let on_edge = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom].map(|e| self.est.on_edge(e));
        let over = self.est.apply(now, dx as i32, dy as i32);
        let mut out = vec![self.mouse(now, dx, dy, 0, 0)];
        // Past a side of another link (not of the one in use): that one is
        // in use from now on, checked and pushed afresh. A side with no link
        // keeps the pointer: Android stops it there.
        if over.past(self.facing()) <= 0.0
            && let Some(i) = self.p.links.iter().position(|s| over.past(s.edge.facing()) > 0.0)
        {
            self.cur = i;
            self.clear_push();
            self.checked = false;
            // A drag held on the device went to another side: its catcher
            // goes there too, and says again when the drag is over it.
            if self.grab.signaled && self.buttons != 0 {
                self.grab.over = false;
                out.push(Out::Grabbing);
            }
        }
        let facing = self.facing();
        let was_on_edge = on_edge[facing as usize];
        // Raw px of this report toward the facing edge (negative: away).
        let toward = match facing {
            Edge::Left => -dx,
            Edge::Right => dx,
            Edge::Top => -dy,
            Edge::Bottom => dy,
        } as f32;
        if toward <= 0.0 {
            // Sliding along the edge keeps the push; moving away (more than
            // a px of jitter) ends it. The check holds until the pointer is
            // really away: a slide along the edge must not slam again.
            if toward < -1.0 {
                self.clear_push();
            }
            if self.est.dist_from(facing) > CHECK_AWAY {
                self.checked = false;
            }
            return out;
        }
        let past = over.past(facing);
        if past <= 0.0 {
            return out;
        }
        // The button of a carried drag does not hold the pointer here: going
        // back takes the drag back to the desktop. Nor does one dragging over
        // the catcher: going back brings that drag.
        let carried = self.carry.filter(|c| c.on_device).map_or(0, |c| c.bit);
        let bring = self.bringing();
        let free = carried | if bring { self.buttons } else { 0 };
        if self.buttons & !free != 0 || self.returned {
            return out;
        }
        if !self.checked && !self.p.exact {
            // First make sure the pointer really is on the edge: a drifted
            // estimate must not hand control back from mid-screen. Nothing
            // before this counts: neither the motion that brought the
            // pointer here nor a push the estimate only imagined.
            self.checked = true;
            self.clear_push();
            out.push(self.slam_normal(now));
            // A pause Android's velocity tracker takes for a stop: the next
            // report is not accelerated by the slam (R7).
            self.hold = Some(now + QUIET_GAP);
            return out;
        }
        // Raw px of this report past the edge: all of it from on the edge,
        // else the part beyond it, without Android's gain.
        let raw = if was_on_edge {
            toward
        } else {
            past / over.gain.max(f32::EPSILON)
        };
        let drag = self.carry.is_some() || bring;
        let go = if drag {
            self.pressure += raw;
            self.pressure >= self.side().resist
        } else {
            let rule = self.p.push;
            if self.push_last.is_none_or(|l| now.saturating_sub(l) > rule.gap) {
                self.push = 0.0;
                self.push_since = now;
            }
            self.push_last = Some(now);
            self.push += raw;
            self.push >= rule.px && now.saturating_sub(self.push_since) >= rule.min
        };
        if !go {
            return out;
        }
        self.returned = true;
        self.clear_push();
        if let Some(c) = self.carry.take()
            && c.on_device
        {
            out.push(Out::CancelCarry);
            out.extend(self.set_button(c.bit, false, now));
        }
        if bring && let Some(button) = code_of(self.buttons) {
            out.push(Out::Bring { button });
            // Every button comes up here: the drop on the catcher.
            self.buttons = 0;
            out.push(self.mouse(now, 0, 0, 0, 0));
            self.grab = Grab::default();
        }
        out.push(Out::Return {
            link: self.link().0,
            frac: self.est.frac_along(facing),
        });
        out
    }

    fn clear_push(&mut self) {
        self.pressure = 0.0;
        self.push = 0.0;
        self.push_last = None;
    }

    /// A drag held on the device is over its catcher, with nothing carried.
    fn bringing(&self) -> bool {
        self.grab.over && self.buttons != 0 && self.carry.is_none()
    }

    /// The catcher says whether the device's drag is over it. Only for a
    /// drag it was put up for ([`Out::Grabbing`]) and still held.
    pub fn bring_over(&mut self, over: bool) {
        if self.grab.signaled && self.buttons != 0 {
            self.grab.over = over;
        }
    }

    /// Sends what waited for its time: the placement, or coalesced motion.
    pub fn tick(&mut self, now: Duration) -> Vec<Out> {
        if let Some(target) = self.place {
            let last = self.last_report.unwrap_or_default();
            if self.last_report.is_some() && now < last + PLACE_GAP {
                return Vec::new();
            }
            self.place = None;
            let along = target / self.p.accel.scale;
            // The motion that came meanwhile goes in the same report: after
            // the quiet gap Android gives it its plain gain. Sent alone a few
            // ms later it looked like a flick and was tripled (F61: 439 raw
            // px became ~1190 on the tablet).
            let bx = self.acc.0.trunc();
            let by = self.acc.1.trunc();
            self.acc.0 -= bx;
            self.acc.1 -= by;
            let (dx, dy) = if self.facing().is_vertical() {
                (clamp_i16(bx), clamp_i16(along + by))
            } else {
                (clamp_i16(along + bx), clamp_i16(by))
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
                    let before = self.buttons;
                    if let Some(o) = self.set_button(bit, pressed, now) {
                        out.push(o);
                    }
                    self.grab_buttons(before, &mut out);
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

    /// The buttons changed on the device: a new press starts a possible
    /// drag; the last release ends it.
    fn grab_buttons(&mut self, before: u8, out: &mut Vec<Out>) {
        if before == 0 && self.buttons != 0 {
            self.grab = Grab::default();
        } else if before != 0 && self.buttons == 0 {
            if self.grab.signaled {
                out.push(Out::GrabOver);
            }
            self.grab = Grab::default();
        }
    }

    /// Raw (unaccelerated) desktop motion: Android applies its own curve, as
    /// for a mouse plugged into it.
    pub fn motion(&mut self, ux: f32, uy: f32, now: Duration) -> Vec<Out> {
        if !self.visiting {
            return Vec::new();
        }
        self.acc.0 += ux;
        self.acc.1 += uy;
        let mut out = Vec::new();
        if self.buttons != 0 && self.carry.is_none() && !self.grab.signaled {
            self.grab.moved += ux.abs() + uy.abs();
            if self.grab.moved >= GRAB_MOVE {
                self.grab.signaled = true;
                out.push(Out::Grabbing);
            }
        }
        out.extend(self.tick(now));
        out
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
        if !pressed && let Some(c) = self.carry.take_if(|c| c.code == code) {
            let mut out = Vec::new();
            if c.on_device && !self.defer(Deferred::Button(bit, false)) {
                out = self.flush_motion(now);
                out.extend(self.set_button(bit, false, now));
            }
            out.push(Out::Drop {
                on_device: c.on_device,
            });
            return out;
        }
        if self.defer(Deferred::Button(bit, pressed)) {
            return Vec::new();
        }
        // Pending motion goes out first, whatever the coalescing gap says.
        let mut out = self.flush_motion(now);
        if self.returned {
            // Brought to the desktop meanwhile: not the device's any more.
            return out;
        }
        let before = self.buttons;
        out.extend(self.set_button(bit, pressed, now));
        self.grab_buttons(before, &mut out);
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

    /// The pointer brought files dragged on the desktop, held by button
    /// `code` (pressed there, so the device has not seen it).
    pub fn carry(&mut self, code: u32) {
        if !self.visiting {
            return;
        }
        self.carry = mouse_button_bit(code).map(|bit| Carry {
            code,
            bit,
            on_device: false,
        });
    }

    pub fn carrying(&self) -> bool {
        self.carry.is_some()
    }

    /// The device is ready to drag the carried files: the button goes down
    /// there, where the pointer is (after the placement, if that still waits).
    pub fn carry_press(&mut self, now: Duration) -> Vec<Out> {
        let Some(c) = self.carry.as_mut().filter(|c| !c.on_device) else {
            return Vec::new();
        };
        c.on_device = true;
        let bit = c.bit;
        if self.defer(Deferred::Button(bit, true)) {
            return Vec::new();
        }
        let mut out = self.flush_motion(now);
        out.extend(self.set_button(bit, true, now));
        out
    }

    /// The compositor took control back (for any reason).
    pub fn leave(&mut self, now: Duration) -> Vec<Out> {
        let mut out = Vec::new();
        if !self.visiting {
            return out;
        }
        self.visiting = false;
        self.grab = Grab::default();
        if self.carry.take().is_some_and(|c| c.on_device) {
            out.push(Out::CancelCarry);
        }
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
        if !self.p.exact {
            out.push(self.slam(now));
        }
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
            links: vec![Side::new(1, Edge::Right, 24.0)],
            width: 2560,
            height: 1600,
            push: PushRule::default(),
            accel: AccelParams::default(),
            exact: false,
        })
    }

    /// Enters at `t` and lets the placement go out ([`PLACE_GAP`] later).
    fn entered(c: &mut Controller, frac: f32, t: u64) {
        c.enter(1, frac, ms(t));
        let placed = mice(&c.tick(ms(t) + PLACE_GAP));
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
        // placement waits for the 55 ms quiet gap after that.
        let out = c.enter(1, 0.5, ms(10));
        assert_eq!(out[0], Out::KeyboardUp);
        let park = mice(&out);
        assert_eq!(park.len(), 1);
        assert_eq!((park[0].dx, park[0].dy), (-32767, -32767));
        assert_eq!(c.deadline(), Some(ms(65)));
        // Motion meanwhile only accumulates.
        assert!(mice(&c.motion(5.0, 0.0, ms(20))).is_empty());
        assert!(mice(&c.tick(ms(64))).is_empty());
        // It goes out with the placement, at the plain gain (F61).
        let placed = mice(&c.tick(ms(65)));
        assert_eq!(placed.len(), 1);
        assert_eq!((placed[0].dx, placed[0].dy), (5, 800));
        assert_eq!(c.estimate(), (5.0, 800.0));
        assert!(mice(&c.tick(ms(69))).is_empty());
        assert_eq!(c.deadline(), None);
    }

    #[test]
    fn a_pointer_of_our_own_is_placed_at_once_and_returns_on_the_push_alone() {
        let mut c = tablet_right_of_desktop();
        c.p.exact = true;
        assert!(c.connected(ms(0)).is_empty());
        let out = mice(&c.enter(1, 0.5, ms(10)));
        assert_eq!((out.len(), out[0].dx, out[0].dy), (1, 0, 0));
        assert_eq!(c.estimate(), (0.0, 799.5));
        assert_eq!(c.deadline(), None);
        // A press right after lands there: nothing waits.
        assert_eq!(mice(&c.button(0x110, true, ms(11))).len(), 1);
        c.button(0x110, false, ms(20));
        // Turned meanwhile: same fraction of the edge.
        c.resize(1600, 2560, ms(30));
        assert_eq!(c.estimate(), (0.0, 1279.5));
        let (mut t, mut back) = (100, None);
        while back.is_none() && t < 2000 {
            let out = c.motion(-4.0, 0.0, ms(t));
            assert!(mice(&out).iter().all(|m| m.dx > -100), "no slam: {out:?}");
            back = out.iter().any(is_return).then_some(t);
            t += 8;
        }
        // 120 px at 4 px per 8 ms: the push, and no check before it.
        assert!((330..=350).contains(&back.unwrap()), "{back:?}");
        assert!(mice(&c.leave(ms(t))).is_empty());
    }

    #[test]
    fn a_fraction_that_is_not_a_number_places_in_the_middle() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, f32::NAN, 100);
        assert_eq!(c.estimate(), (0.0, 800.0));
    }

    /// A device at `speed`, where the reports really take the pointer.
    struct Device(Estimator);

    impl Device {
        fn new(speed: i32) -> Self {
            Self(Estimator::new(at_speed(speed), 2560, 1600))
        }

        /// Whether the pointer was given back among `out`.
        fn takes(&mut self, out: &[Out], t: u64) -> bool {
            for m in mice(out) {
                self.0.apply(ms(t), m.dx as i32, m.dy as i32);
            }
            out.iter().any(is_return)
        }
    }

    fn at_speed(speed: i32) -> AccelParams {
        AccelParams { scale: (speed as f32 / 4.0).exp2(), ..AccelParams::default() }
    }

    /// `raw` px sideways at 4 px every 6 ms; whether the pointer was given back.
    fn walk(c: &mut Controller, d: &mut Device, t: &mut u64, raw: i32) -> bool {
        let mut back = false;
        for _ in 0..raw.abs() / 4 {
            back |= d.takes(&c.motion(4.0 * raw.signum() as f32, 0.0, ms(*t)), *t);
            *t += 6;
        }
        *t += 100;
        back |= d.takes(&c.tick(ms(*t)), *t);
        *t += 100;
        back
    }

    #[test]
    fn a_pointer_speed_changed_during_the_visit_does_not_give_the_pointer_back_from_mid_screen() {
        // Not told, it does: this is the fault.
        for told in [false, true] {
            let mut c = tablet_right_of_desktop();
            let mut d = Device::new(0);
            d.takes(&c.connected(ms(0)), 0);
            d.takes(&c.enter(1, 0.5, ms(100)), 100);
            d.takes(&c.tick(ms(155)), 155);
            let mut t = 1000;
            assert!(!walk(&mut c, &mut d, &mut t, 400));
            // The person sets the slowest speed over there.
            d.0.params = at_speed(-7);
            if told {
                assert!(c.set_accel(at_speed(-7), ms(t)).is_empty(), "the pointer does not jump");
            }
            assert!(!walk(&mut c, &mut d, &mut t, 6400));
            let x = d.0.x;
            assert!((1900.0..2560.0).contains(&x), "{x}");
            let back = walk(&mut c, &mut d, &mut t, -3600);
            assert_eq!(back, !told);
            if told {
                assert!(d.0.x > 700.0, "still mid-screen: {}", d.0.x);
                assert!((c.estimate().0 - d.0.x).abs() < 4.0, "{:?} {}", c.estimate(), d.0.x);
                // Really against the edge it goes back.
                assert!(walk(&mut c, &mut d, &mut t, -6400));
            }
        }
    }

    #[test]
    fn a_pointer_speed_learnt_just_after_entering_places_the_pointer_again() {
        for answer in [20, 120] {
            let mut c = tablet_right_of_desktop();
            let mut d = Device::new(-7);
            d.takes(&c.connected(ms(0)), 0);
            d.takes(&c.enter(1, 0.5, ms(1000)), 1000);
            if answer > 55 {
                d.takes(&c.tick(ms(1055)), 1055);
                assert!(d.0.y < 300.0, "placed by the wrong speed: {}", d.0.y);
            }
            let t = 1000 + answer;
            d.takes(&c.set_accel(at_speed(-7), ms(t)), t);
            d.takes(&c.tick(ms(t + 55)), t + 55);
            assert!((d.0.y - 800.0).abs() < 2.0, "{answer}: {}", d.0.y);
            assert!((c.estimate().1 - d.0.y).abs() < 1.0);
            assert!(c.set_accel(at_speed(-7), ms(t + 60)).is_empty(), "the same again changes nothing");
        }
    }

    #[test]
    fn a_pointer_speed_learnt_with_a_button_held_moves_nothing() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        c.button(0x110, true, ms(200));
        assert!(c.set_accel(at_speed(3), ms(210)).is_empty());
        assert_eq!(c.estimate(), (0.0, 800.0));
        assert_eq!(c.deadline(), None);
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
        // Keep pushing left against the edge: reaching it first slams the
        // pointer against it (normal only); then a deliberate push returns:
        // 120 raw px for at least 150 ms.
        let mut ret = None;
        let mut checks = Vec::new();
        let mut pushed = 0;
        let mut first = None;
        for _ in 0..60 {
            for o in c.motion(-4.0, 0.0, ms(t)) {
                match o {
                    Out::Return { frac, .. } if ret.is_none() => ret = Some((frac, pushed, t)),
                    Out::Mouse(m) if m.dx == -32767 => {
                        checks.push(pushed);
                        first.get_or_insert(t);
                    }
                    _ => {}
                }
            }
            pushed += 4;
            t += 16;
        }
        assert_eq!(checks.len(), 1, "one check: {checks:?}");
        // The way back from 30 px in: the check comes on reaching the edge.
        assert!(checks[0] <= 12, "on reaching the edge: {checks:?}");
        let (frac, at, when) = ret.expect("returned");
        assert!(at >= checks[0] + 120 && at <= checks[0] + 136, "{at}");
        assert!(when - first.unwrap() >= 150, "{when}");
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
        assert_eq!(c.deadline(), Some(ms(at) + QUIET_GAP));
        // After the pause: what was held toward the edge is no push and
        // would move nothing (the slam put the pointer on the edge): dropped
        // (R-F61 B4). Still no return.
        let out = c.tick(ms(at) + QUIET_GAP);
        assert!(mice(&out).is_empty() && !out.iter().any(is_return), "{out:?}");
        assert_eq!(c.estimate().0, 0.0);
        // Away from the edge it goes out as it came (Android's plain gain).
        let out = c.motion(8.0, 0.0, ms(at) + QUIET_GAP + ms(8));
        assert_eq!(mice(&out).iter().map(|m| m.dx).collect::<Vec<_>>(), [8]);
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
        // Released: the next push checks the edge, a deliberate push returns.
        let out = c.motion(-8.0, 0.0, ms(t + 16));
        assert!(mice(&out).iter().any(|m| m.dx == -32767));
        assert!(!out.iter().any(is_return));
        let mut back = None;
        for i in 2..40 {
            if c.motion(-8.0, 0.0, ms(t + 16 * i)).iter().any(is_return) {
                back.get_or_insert(i);
            }
        }
        // 120 px at 8 a report after the check's pause, and 150 ms.
        let i = back.expect("returned");
        assert!((15..=20).contains(&i), "{i}");
    }

    const BTN_LEFT: u32 = 0x110;

    #[test]
    fn carried_files_without_a_device_drag_are_handed_to_the_caller() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        c.carry(BTN_LEFT);
        let moved = c.motion(30.0, 0.0, ms(200));
        assert!(mice(&moved).iter().all(|m| m.buttons == 0));
        let up = c.button(BTN_LEFT, false, ms(220));
        assert_eq!(up, vec![Out::Drop { on_device: false }]);
        assert!(!c.carrying());
        // The desktop's button never went down here: nothing to release.
        assert!(mice(&c.leave(ms(300))).iter().all(|m| m.buttons == 0));
    }

    #[test]
    fn the_device_drag_holds_the_button_until_the_drop() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        // Ready before the placement: the press waits for it.
        c.enter(1, 0.5, ms(100));
        c.carry(BTN_LEFT);
        assert!(c.carry_press(ms(110)).is_empty());
        let placed = mice(&c.tick(ms(155)));
        assert_eq!((placed[0].dy, placed[0].buttons), (800, 0));
        let pressed = mice(&c.tick(ms(159)));
        assert_eq!(pressed.last().map(|m| m.buttons), Some(1));
        // Dragging on the device: the reports carry the button.
        let moved = mice(&c.motion(-40.0, 30.0, ms(200)));
        assert!(moved.iter().all(|m| m.buttons == 1));
        // Only one press, however often the device says it is ready.
        assert!(c.carry_press(ms(201)).is_empty());
        let up = c.button(BTN_LEFT, false, ms(240));
        assert_eq!(mice(&up).last().map(|m| m.buttons), Some(0));
        assert_eq!(up.last(), Some(&Out::Drop { on_device: true }));
    }

    #[test]
    fn going_back_with_a_carried_drag_ends_it_on_the_device_first() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        c.carry(BTN_LEFT);
        c.carry_press(ms(150));
        let mut seen = Vec::new();
        let mut t = 200;
        for _ in 0..20 {
            seen.extend(c.motion(-8.0, 0.0, ms(t)));
            t += 16;
        }
        let at = |pred: &dyn Fn(&Out) -> bool| seen.iter().position(pred).unwrap();
        let cancel = at(&|o| *o == Out::CancelCarry);
        let up = at(&|o| matches!(o, Out::Mouse(m) if m.buttons == 0));
        let ret = at(&is_return);
        assert!(cancel < up && up < ret, "{seen:?}");
        // The desktop's release that follows is not a drop any more.
        assert!(!c.button(BTN_LEFT, false, ms(t)).iter().any(|o| matches!(o, Out::Drop { .. })));
    }

    #[test]
    fn a_drag_over_the_catcher_comes_to_the_desktop_with_its_button() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        c.button(BTN_LEFT, true, ms(150));
        // A drag on the device, toward the desktop: the catcher is asked for once.
        let mut seen = Vec::new();
        let mut t = 200;
        for _ in 0..20 {
            seen.extend(c.motion(-8.0, 0.0, ms(t)));
            t += 16;
        }
        assert_eq!(seen.iter().filter(|o| **o == Out::Grabbing).count(), 1);
        // Not over the catcher yet: the held button keeps the pointer here.
        assert!(!seen.iter().any(is_return));
        c.bring_over(true);
        let mut seen = Vec::new();
        for _ in 0..12 {
            seen.extend(c.motion(-8.0, 0.0, ms(t)));
            t += 16;
        }
        let at = |pred: &dyn Fn(&Out) -> bool| seen.iter().position(pred);
        let bring = at(&|o| *o == Out::Bring { button: BTN_LEFT }).expect("bring");
        let up = at(&|o| matches!(o, Out::Mouse(m) if m.buttons == 0)).unwrap();
        let ret = at(&is_return).unwrap();
        assert!(bring < up && up < ret, "{seen:?}");
        // The desktop's release that follows is not the device's.
        assert!(mice(&c.button(BTN_LEFT, false, ms(t))).is_empty());
        assert!(!seen.contains(&Out::GrabOver));
    }

    #[test]
    fn a_drag_let_go_on_the_device_takes_its_catcher_away() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        // A click is no drag: no catcher.
        let mut out = c.button(BTN_LEFT, true, ms(150));
        out.extend(c.motion(2.0, 1.0, ms(160)));
        out.extend(c.button(BTN_LEFT, false, ms(170)));
        assert!(!out.iter().any(|o| matches!(o, Out::Grabbing | Out::GrabOver)));
        c.button(BTN_LEFT, true, ms(200));
        assert!(c.motion(20.0, 0.0, ms(210)).contains(&Out::Grabbing));
        // The catcher's word about a drag no longer held changes nothing.
        let up = c.button(BTN_LEFT, false, ms(230));
        assert_eq!(up.last(), Some(&Out::GrabOver));
        c.bring_over(true);
        let mut t = 250;
        let mut back = Vec::new();
        for _ in 0..8 {
            back.extend(c.motion(-8.0, 0.0, ms(t)));
            t += 16;
        }
        assert!(!back.iter().any(|o| matches!(o, Out::Bring { .. })));
    }

    #[test]
    fn leaving_during_a_device_drag_cancels_it_before_the_release() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        c.carry(BTN_LEFT);
        c.carry_press(ms(150));
        let out = c.leave(ms(200));
        assert_eq!(out[0], Out::CancelCarry);
        assert_eq!(mice(&out)[0].buttons, 0);
        // Not carried on the device: leaving has nothing to cancel.
        entered(&mut c, 0.5, 300);
        c.carry(BTN_LEFT);
        assert!(!c.leave(ms(400)).contains(&Out::CancelCarry));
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
        let again = c.enter(1, 0.5, ms(220));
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
                links: vec![Side::new(1, edge, 24.0)],
                width: 2560,
                height: 1600,
                push: PushRule::default(),
                accel: AccelParams::default(),
                exact: false,
            });
            let s = mice(&c.connected(ms(0)));
            assert_eq!((s[0].dx, s[0].dy), slam, "{edge:?}");
            let again = mice(&c.enter(1, 0.5, ms(100)));
            assert_eq!((again[0].dx, again[0].dy), slam, "{edge:?}");
            let p = mice(&c.tick(ms(155)));
            assert_eq!((p[0].dx, p[0].dy), place, "{edge:?}");
        }
    }

    #[test]
    fn a_click_before_the_placement_waits_for_it() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        c.enter(1, 0.5, ms(100));
        // Re-entered and clicked at once: nothing lands on the parked pointer,
        // and the placement is not rushed into the slam's velocity.
        assert!(c.button(0x110, true, ms(110)).is_empty());
        assert!(c.axis((0.0, 120.0), (0.0, 0.0), ms(112)).is_empty());
        assert!(c.button(0x110, false, ms(115)).is_empty());
        assert!(mice(&c.tick(ms(150))).is_empty());
        let placed = mice(&c.tick(ms(155)));
        assert_eq!((placed[0].dx, placed[0].dy, placed[0].buttons), (0, 800, 0));
        assert_eq!(c.deadline(), Some(ms(159)));
        let after = mice(&c.tick(ms(159)));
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
        let placed = mice(&c.tick(ms(255)));
        // A quarter of the way down the (now longer) edge.
        assert_eq!((placed[0].dx, placed[0].dy), (0, 640));
        assert_eq!(c.estimate(), (0.0, 640.0));
    }

    // F61: what the device did on 21/12 (getevent on the tablet): the motion
    // held back during the placement went out as one report 4 ms after it,
    // which Android took for a flick and accelerated (×2.5 there).
    #[test]
    fn the_motion_held_back_by_the_placement_is_not_accelerated() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        c.enter(1, 0.5, ms(100));
        // The hand goes on into the device at 625 counts/s (5 px every 8 ms).
        let hand = AccelParams::default().gain(Some(625.0));
        let mut t = 100;
        let mut gains = Vec::new();
        for _ in 0..40 {
            t += 8;
            let x0 = c.estimate().0;
            let sent: i32 = mice(&c.motion(5.0, 0.0, ms(t))).iter().map(|m| m.dx as i32).sum();
            if sent > 0 {
                gains.push((c.estimate().0 - x0) / sent as f32);
            }
        }
        // Each report moves the pointer at most as the hand's speed does,
        // right after the edge as well as away from it.
        assert!(gains.len() > 30, "{gains:?}");
        assert!(gains.iter().all(|g| *g <= hand + 0.01), "faster than the hand ({hand}): {gains:?}");
        // All of the hand's motion arrives.
        assert!((c.estimate().0 - 200.0 * hand).abs() < 200.0 * (hand - 1.0) + 1.0, "{}", c.estimate().0);
    }

    /// Moves the pointer `n` reports of `dx` raw px every `gap_ms`, from `t`;
    /// returns the time after, the raw px sent toward the facing edge after
    /// the edge check, and when control came back (if it did).
    fn push_left(c: &mut Controller, t: &mut u64, dx: f32, gap_ms: u64, n: usize) -> (f32, Option<u64>) {
        let mut after_check = 0.0;
        let mut checked = false;
        let mut back = None;
        for _ in 0..n {
            *t += gap_ms;
            let out = c.motion(dx, 0.0, ms(*t));
            for o in &out {
                match o {
                    Out::Mouse(m) if m.dx == -32767 => checked = true,
                    Out::Mouse(m) if checked && m.dx < 0 => after_check += -(m.dx as f32),
                    Out::Return { .. } if back.is_none() => back = Some(*t),
                    _ => {}
                }
            }
            if back.is_some() {
                break;
            }
        }
        (after_check, back)
    }

    fn settle(c: &mut Controller, t: &mut u64, until: u64) -> bool {
        let mut back = false;
        while *t < until {
            *t += 4;
            back |= c.tick(ms(*t)).iter().any(is_return);
        }
        back
    }

    // F61: a quick move that ends on the facing edge took control back to the
    // desktop: 24 px of overshoot (accelerated) checked the edge, and the
    // motion held during the check (40 ms) was already 24 px more.
    #[test]
    fn touching_the_edge_on_the_way_does_not_hand_control_back() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        let mut t = 200;
        // 200 px into the device, slowly.
        for _ in 0..40 {
            t += 8;
            c.motion(5.0, 0.0, ms(t));
        }
        // Back to the edge at 2800 counts/s (25 px every 9 ms, as the hand
        // did on the tablet), going on for 60 ms there, then stopping.
        let start = c.estimate().0;
        assert!(start > 150.0, "{start}");
        let mut back = None;
        for _ in 0..20 {
            if c.estimate().0 == 0.0 || back.is_some() {
                break;
            }
            back = push_left(&mut c, &mut t, -25.0, 9, 1).1;
        }
        assert!(back.is_none() && c.estimate().0 == 0.0, "at the edge: {:?}", c.estimate());
        let (_, back) = push_left(&mut c, &mut t, -25.0, 9, 7);
        assert!(back.is_none(), "control went back after a touch of the edge");
        let until = t + 300;
        assert!(!settle(&mut c, &mut t, until), "nor once the hand stopped");
    }

    // F61: the push that takes control back is measured in hand motion, so a
    // fast hand (Android's gain ×3) needs as much as a slow one, and it lasts.
    #[test]
    fn a_deliberate_push_returns_and_acceleration_does_not_shorten_it() {
        for (dx, gap) in [(-3.0, 9), (-25.0, 9), (-60.0, 8)] {
            let mut c = tablet_right_of_desktop();
            c.connected(ms(0));
            entered(&mut c, 0.5, 100);
            let mut t = 200;
            // On the edge from the start: the first report checks it.
            let t0 = t;
            let (raw, back) = push_left(&mut c, &mut t, dx, gap, 400);
            let at = back.unwrap_or_else(|| panic!("{dx}: no return"));
            assert!(raw >= 120.0, "{dx}: back after {raw} raw px of push");
            assert!(at - t0 >= 150, "{dx}: back {} ms into the push", at - t0);
        }
    }

    // F61: a pause in the push starts it over, as the Dock's Soft barrier.
    #[test]
    fn a_pause_in_the_push_starts_it_over() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        let mut t = 200;
        // On the edge: the touch that checks it and its pause.
        let (_, back) = push_left(&mut c, &mut t, -2.0, 8, 1);
        let until = t + 100;
        assert!(back.is_none() && !settle(&mut c, &mut t, until));
        // 90 px in 120 ms, a 250 ms pause, 96 more in 128 ms: either would
        // be short; together they would pass.
        let (_, back) = push_left(&mut c, &mut t, -6.0, 8, 15);
        assert!(back.is_none());
        let until = t + 250;
        assert!(!settle(&mut c, &mut t, until));
        let (_, back) = push_left(&mut c, &mut t, -6.0, 8, 16);
        assert!(back.is_none(), "the push before the pause still counted");
        // Without the pause the same hand returns.
        let (_, back) = push_left(&mut c, &mut t, -6.0, 8, 12);
        assert!(back.is_some(), "a push that goes on returns");
    }

    // F61: a drag crosses at the short push (`resist`), with no wait.
    #[test]
    fn a_carried_drag_goes_back_at_the_short_push() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        c.carry(BTN_LEFT);
        c.carry_press(ms(160));
        let mut t = 200;
        let (_, back) = push_left(&mut c, &mut t, -8.0, 8, 40);
        let at = back.expect("returned");
        // Right after the check's quiet gap: no 150 ms push.
        assert!(at - 200 <= 8 + 55 + 8, "{} ms", at - 200);
    }

    // R-F61 B4: the rest of a flick, held while the check settled, is no
    // push: dumped after the quiet gap, it plus a light touch 150 ms later
    // took control back.
    #[test]
    fn the_rest_of_a_flick_held_by_the_check_is_no_push() {
        let mut c = tablet_right_of_desktop();
        c.connected(ms(0));
        entered(&mut c, 0.5, 100);
        // On the edge: the flick's first report checks it, the rest (120 raw
        // px) comes during the quiet gap.
        let mut t = 200;
        let mut out = c.motion(-20.0, 0.0, ms(t));
        assert!(mice(&out).iter().any(|m| m.dx == -32767), "checked");
        for _ in 0..6 {
            t += 8;
            out.extend(c.motion(-20.0, 0.0, ms(t)));
        }
        let until = t + 60;
        assert!(!settle(&mut c, &mut t, until));
        // A light touch of the edge 160 ms later.
        t += 160;
        out.extend(c.motion(-20.0, 0.0, ms(t)));
        assert!(!out.iter().any(is_return), "the flick's rest counted as push");
        let until = t + 300;
        assert!(!settle(&mut c, &mut t, until));
        // A real push still returns.
        let (_, back) = push_left(&mut c, &mut t, -6.0, 8, 400);
        assert!(back.is_some());
    }

    // R-F61 (several areas): the push that takes a drag back is the one of
    // the link it goes through.
    #[test]
    fn a_drag_goes_back_at_the_resist_of_its_link() {
        let back_after = |link: u8, d: (f32, f32)| {
            let mut c = Controller::new(LinkParams {
                links: vec![Side::new(1, Edge::Bottom, 24.0), Side::new(2, Edge::Left, 200.0)],
                width: 2560,
                height: 1600,
                push: PushRule::default(),
                accel: AccelParams::default(),
                exact: false,
            });
            c.connected(ms(0));
            c.enter(link, 0.5, ms(100));
            c.tick(ms(100) + PLACE_GAP);
            c.carry(BTN_LEFT);
            c.carry_press(ms(160));
            let mut t = 200;
            let got = push(&mut c, &mut t, d, 100).expect("returned");
            assert_eq!(got.0, link);
            t - 200
        };
        // Up through link 1 (24 px): right after the check's quiet gap.
        let short = back_after(1, (0.0, -8.0));
        assert!(short <= 8 + 55 + 8, "{short} ms");
        // Right through link 2 (200 px): 200 px of hand at 1 px/ms.
        let long = back_after(2, (8.0, 0.0));
        assert!(long >= 150, "{long} ms");
    }

    // R-F61 (several areas): a drag on the device that goes over to the side
    // of another link has its catcher moved there.
    #[test]
    fn a_drag_that_changes_side_asks_for_its_catcher_again() {
        let mut c = tab_below_and_left();
        c.connected(ms(0));
        // In through link 1 near the right end of the device's top side.
        c.enter(1, 0.95, ms(100));
        c.tick(ms(100) + PLACE_GAP);
        c.button(BTN_LEFT, true, ms(160));
        let mut t = 200;
        let mut seen = Vec::new();
        for _ in 0..4 {
            t += 8;
            seen.extend(c.motion(0.0, -8.0, ms(t)));
        }
        assert_eq!(seen.iter().filter(|o| **o == Out::Grabbing).count(), 1);
        c.bring_over(true);
        // Over to the right side, link 2's: asked for again, and the word
        // of the old catcher no longer counts.
        for _ in 0..30 {
            t += 8;
            seen.extend(c.motion(20.0, 0.0, ms(t)));
            seen.extend(c.tick(ms(t)));
        }
        assert_eq!(seen.iter().filter(|o| **o == Out::Grabbing).count(), 2, "{seen:?}");
        assert!(!seen.iter().any(is_return), "brought by the old catcher's word");
        c.bring_over(true);
        let back = push(&mut c, &mut t, (8.0, 0.0), 40);
        assert_eq!(back.map(|b| b.0), Some(2));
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

    /// The Tab below eDP-1 (link 1: the desktop's bottom edge, the device's
    /// top side faces it) and left of DP-2 (link 2: the desktop's left
    /// edge, the device's right side).
    fn tab_below_and_left() -> Controller {
        Controller::new(LinkParams {
            links: vec![Side::new(1, Edge::Bottom, 24.0), Side::new(2, Edge::Left, 24.0)],
            width: 2560,
            height: 1600,
            push: PushRule::default(),
            accel: AccelParams::default(),
            exact: false,
        })
    }

    /// Steady reports of `(dx, dy)` every 8 ms: the link and fraction it
    /// went back through, if it did.
    fn push(c: &mut Controller, t: &mut u64, d: (f32, f32), n: usize) -> Option<(u8, f32)> {
        for _ in 0..n {
            *t += 8;
            let mut out = c.motion(d.0, d.1, ms(*t));
            out.extend(c.tick(ms(*t)));
            if let Some(Out::Return { link, frac }) = out.iter().find(|o| is_return(o)) {
                return Some((*link, *frac));
            }
        }
        None
    }

    #[test]
    fn coming_in_through_a_link_puts_the_pointer_on_the_side_that_faces_it() {
        let mut c = tab_below_and_left();
        c.connected(ms(0));
        // Through the left edge of DP-2, a quarter of the way down: the
        // device's right side, a quarter of the way down.
        let park = mice(&c.enter(2, 0.25, ms(100)));
        assert_eq!((park[0].dx, park[0].dy), (32767, -32767));
        c.tick(ms(100) + PLACE_GAP);
        let (x, y) = c.estimate();
        assert!(x >= 2559.0 && (y - 0.25 * 1599.0).abs() <= 1.0, "{:?}", (x, y));
        assert_eq!(c.link(), (2, Edge::Left));
        c.leave(ms(200));
        // Through the bottom of eDP-1, at 60 %: the top side, at 60 %.
        let park = mice(&c.enter(1, 0.6, ms(300)));
        assert_eq!((park[0].dx, park[0].dy), (-32767, -32767));
        c.tick(ms(300) + PLACE_GAP);
        let (x, y) = c.estimate();
        assert!(y == 0.0 && (x - 0.6 * 2559.0).abs() <= 1.0, "{:?}", (x, y));
        assert_eq!(c.link(), (1, Edge::Bottom));
    }

    #[test]
    fn the_pointer_goes_back_through_the_link_of_the_side_it_is_pushed_past() {
        // In through the right side (link 2), out through the top (link 1).
        let mut c = tab_below_and_left();
        c.connected(ms(0));
        c.enter(2, 0.5, ms(100));
        let mut t = 100 + PLACE_GAP.as_millis() as u64;
        c.tick(ms(t));
        // To the middle, slowly.
        assert_eq!(push(&mut c, &mut t, (-4.0, 0.0), 150), None);
        let x = c.estimate().0;
        assert!((800.0..2000.0).contains(&x), "{x}");
        t += 300;
        let (link, frac) = push(&mut c, &mut t, (0.0, -6.0), 200).expect("goes back through the top");
        assert_eq!(link, 1);
        assert_eq!(c.entered(), 2);
        assert!((frac - x / 2559.0).abs() < 0.01, "{frac} vs {}", x / 2559.0);

        // In through the top (link 1), out through the right side (link 2).
        let mut c = tab_below_and_left();
        c.connected(ms(0));
        c.enter(1, 0.5, ms(100));
        let mut t = 100 + PLACE_GAP.as_millis() as u64;
        c.tick(ms(t));
        assert_eq!(push(&mut c, &mut t, (0.0, 4.0), 100), None);
        let y = c.estimate().1;
        t += 300;
        let (link, frac) = push(&mut c, &mut t, (6.0, 0.0), 300).expect("goes back through the right side");
        assert_eq!(link, 2);
        assert!((frac - y / 1599.0).abs() < 0.01, "{frac} vs {}", y / 1599.0);
    }

    #[test]
    fn a_side_with_no_link_keeps_the_pointer() {
        let mut c = tab_below_and_left();
        c.connected(ms(0));
        c.enter(2, 0.5, ms(100));
        let mut t = 100 + PLACE_GAP.as_millis() as u64;
        c.tick(ms(t));
        // Left and bottom sides: nothing beyond them.
        assert_eq!(push(&mut c, &mut t, (-6.0, 0.0), 400), None);
        assert_eq!(c.estimate().0, 0.0);
        assert_eq!(push(&mut c, &mut t, (0.0, 6.0), 400), None);
        assert_eq!(c.estimate().1, 1599.0);
        // The links still work from there.
        t += 300;
        assert_eq!(push(&mut c, &mut t, (6.0, 0.0), 600).map(|(l, _)| l), Some(2));
    }

    #[test]
    fn the_link_in_use_stays_when_the_links_change() {
        let mut c = tab_below_and_left();
        c.enter(2, 0.5, ms(100));
        c.set_links(vec![Side::new(5, Edge::Top, 24.0), Side::new(2, Edge::Left, 24.0)]);
        assert_eq!(c.link(), (2, Edge::Left));
        c.set_links(vec![Side::new(7, Edge::Right, 24.0)]);
        assert_eq!(c.link(), (7, Edge::Right));
    }
}
