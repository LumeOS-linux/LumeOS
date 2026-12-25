//! What goes to a device that also takes datagrams (it says so: [`FromDevice::Motion`]), beside
//! the sealed channel and with keys of its own from the same handshake.
//!
//! On the channel alone a packet that is lost holds back every position after it. Here a
//! position is never a step but the whole way so far ([`Place`]): one that is lost is made good
//! by the next, and one that comes late says nothing new. Whatever must neither be lost nor
//! change places with another (a button, a key, coming in and going out) is a step
//! ([`Step`]), counted from 1: it goes on the channel, and in each datagram too until the
//! device says it has it. It holds the place it happened at.
//!
//! A datagram is `n: u64 BE` (the additional data and the nonce) + AES-256-GCM. The device
//! takes none that is not newer than the last one. [`MotionTaker` in the app](UniversalMotion.kt)
//! is the other end, checked against the same vector.

use std::collections::VecDeque;
use std::io;
use std::time::Duration;

use lume_secure::{Gcm, TAG_LEN};
use tokio::time::Instant;

use crate::ballistics::Ballistics;
use crate::channel::{Keys, ToDevice};
use crate::pointer::STOPPED_GAP;

/// Positions no closer than this on a quick network, as over the cable ...
const QUICK_GAP: Duration = Duration::from_millis(4);
const QUICK: Duration = Duration::from_millis(12);
/// ... and on any other: a frame of a fast screen.
const GAP: Duration = Duration::from_millis(8);
/// Where answers take longer than [`SLOW`], the air is full: half as many of them.
const SLOW_GAP: Duration = Duration::from_millis(16);
const SLOW: Duration = Duration::from_millis(40);
/// The same as [`QUICK`], of an answer over the channel: that one waits its turn in the app.
const CHANNEL_QUICK: Duration = Duration::from_millis(30);
/// The last one again, with nothing new: it may have been the one that was lost. A few times
/// ([`AGAINS`]), and then only as a sign of life.
const AGAIN: Duration = Duration::from_millis(50);
const AGAINS: u32 = 4;
const ALIVE: Duration = Duration::from_millis(250);
/// The same while a step waits to be heard of, a few times; then as [`AGAIN`].
const AGAIN_STEP: Duration = Duration::from_millis(20);
/// Without an answer for this long the datagrams do not get there: the channel has the
/// positions too.
const DEAF: Duration = Duration::from_millis(500);
/// What the first motion after a stop took.
const START: Duration = Duration::from_millis(4);
/// Steps in a datagram, and the longest of them that goes there: making a keyboard is one, and
/// all that follows would wait for the channel to have it there.
const STEPS: usize = 6;
const STEP_MAX: usize = 1000;
/// What fits one packet everywhere, a VPN included.
pub const MAX_DATAGRAM: usize = 1200;

/// Where the pointer is, and what is pressed.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum At {
    /// Nowhere yet.
    #[default]
    None,
    /// The way the pointer is to go on this connection: the mouse's own steps, each times the
    /// acceleration Android gives it at the speed the hand had, in 1/[`FINE`]. They wrap.
    Way(i32, i32),
    /// In px of the screen.
    Px(f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Place {
    pub at: At,
    pub buttons: u8,
    /// Wheel steps so far. They wrap.
    pub wheel: i32,
    pub pan: i32,
    /// How long the mouse was moving, in ms; it wraps. The app plays each stretch in about that
    /// time, however it came.
    pub ms: u16,
}

pub const PLACE_LEN: usize = 20;
/// Of a step of the mouse, in a [`At::Way`].
pub const FINE: f32 = 16.0;

impl Place {
    fn encode(&self, o: &mut Vec<u8>) {
        let (kind, a, b) = match self.at {
            At::None => (0, [0; 4], [0; 4]),
            At::Way(x, y) => (1, x.to_le_bytes(), y.to_le_bytes()),
            At::Px(x, y) => (2, x.to_le_bytes(), y.to_le_bytes()),
        };
        o.extend_from_slice(&[kind, self.buttons]);
        o.extend_from_slice(&a);
        o.extend_from_slice(&b);
        o.extend_from_slice(&self.wheel.to_le_bytes());
        o.extend_from_slice(&self.pan.to_le_bytes());
        o.extend_from_slice(&self.ms.to_le_bytes());
    }

    /// Takes `m` in, if it is no more than motion from here.
    fn go(&mut self, m: &ToDevice) -> bool {
        match *m {
            ToDevice::Pointer { x, y, buttons, wheel, pan } if buttons == self.buttons => {
                self.at = At::Px(x, y);
                self.roll(wheel.into(), pan.into());
                true
            }
            _ => false,
        }
    }

    fn roll(&mut self, wheel: i32, pan: i32) {
        self.wheel = self.wheel.wrapping_add(wheel);
        self.pan = self.pan.wrapping_add(pan);
    }
}

/// One end of the datagrams, without the socket.
pub struct Motion {
    seal: Gcm,
    open: Gcm,
    /// The next datagram.
    n: u64,
    /// The newest answer.
    heard_n: u64,
    place: Place,
    /// When the mouse last moved, and for how long in all.
    moved: Option<Instant>,
    moving: Duration,
    /// Android's acceleration, as the hand's speed asks for it, and the way it makes, unrounded.
    accel: Ballistics,
    way: (f64, f64),
    step: u32,
    /// Not heard of yet, oldest first; none where it is too long for here.
    waiting: VecDeque<(u32, Option<Vec<u8>>, Instant)>,
    /// The longest one took to be heard of, since [`Self::slowest`] was asked.
    slowest: Duration,
    visit: bool,
    dirty: bool,
    /// Datagrams since there was anything new.
    same: u32,
    /// How long an answer takes, smoothed: of a datagram, or of the channel where they are not
    /// answered. Zero: not known.
    takes: Duration,
    /// The last datagram went with the ones before it unanswered: the channel carries the motion.
    deaf: bool,
    /// Datagrams answered since [`Self::paces`] was asked.
    answers: u32,
    /// Datagrams with something new, by the gap they kept: quick, plain and slow.
    paces: [u32; 3],
    sent: Instant,
    by_channel: Instant,
    heard: Option<Instant>,
    /// When the last few datagrams went, for how long their answers took.
    asked: VecDeque<(u64, Instant)>,
}

pub struct Answer {
    pub took: Option<Duration>,
}

impl Motion {
    pub fn new(keys: &Keys, android: u8, now: Instant) -> Self {
        Self {
            seal: Gcm::new(&keys.motion_desktop),
            open: Gcm::new(&keys.motion_device),
            n: 1,
            heard_n: 0,
            place: Place::default(),
            moved: None,
            moving: Duration::ZERO,
            accel: Ballistics::new(android, now),
            way: (0.0, 0.0),
            step: 0,
            waiting: VecDeque::new(),
            slowest: Duration::ZERO,
            visit: false,
            dirty: false,
            same: 0,
            takes: Duration::ZERO,
            deaf: true,
            answers: 0,
            paces: [0; 3],
            sent: now,
            by_channel: now,
            heard: None,
            asked: VecDeque::new(),
        }
    }

    /// A visit is under way already.
    pub fn visiting(&mut self) {
        self.visit = true;
    }

    /// The device's pointer speed setting. The app reckons with the same one.
    pub fn speed(&mut self, setting: Option<i8>) {
        self.accel.setting = setting.unwrap_or(0).clamp(-7, 7);
    }

    /// Which Android it is: whether it accelerates can change ([`crate::ballistics::FLAT`]).
    pub fn android(&mut self, android: u8) {
        self.accel.android = android;
    }

    /// The mouse went this far. Android would have given it `gain` times the way, by the speed
    /// it had here; at the other end the air made it another.
    fn moves(&mut self, dx: i32, dy: i32, now: Instant) {
        if (dx, dy) != (0, 0) {
            let since = self.moved.map_or(STOPPED_GAP, |t| now.saturating_duration_since(t));
            self.moving += if since < STOPPED_GAP { since } else { START };
            self.moved = Some(now);
            let gain = self.accel.report(now, dx, dy);
            self.way.0 += f64::from(dx) * gain;
            self.way.1 += f64::from(dy) * gain;
        }
        let fine = |v: f64| (v * f64::from(FINE)).round() as i64 as i32;
        self.place.at = At::Way(fine(self.way.0), fine(self.way.1));
        self.place.ms = self.moving.as_millis() as u16;
    }

    /// `m` as it goes on the channel, if it does: motion waits for [`Self::due`].
    pub fn take(&mut self, m: ToDevice, now: Instant) -> Option<Vec<u8>> {
        if matches!(m, ToDevice::Ping(_) | ToDevice::Rest(_)) {
            return Some(m.encode());
        }
        if let ToDevice::Move { buttons, dx, dy, wheel, pan } = m
            && buttons == self.place.buttons
        {
            if self.by_lines() {
                return Some(m.encode());
            }
            self.moves(dx, dy, now);
            self.place.roll(wheel, pan);
            self.dirty = true;
            return None;
        }
        if self.place.go(&m) {
            self.dirty = true;
            return None;
        }
        self.step = self.step.wrapping_add(1);
        let mut o = vec![0x0b];
        o.extend_from_slice(&self.step.to_le_bytes());
        self.place.encode(&mut o);
        o.extend_from_slice(&m.encode());
        match m {
            ToDevice::Enter => self.visit = true,
            ToDevice::Leave => self.visit = false,
            ToDevice::Press { buttons, .. } => self.place.buttons = buttons,
            ToDevice::Pointer { x, y, buttons, .. } => {
                self.place.at = At::Px(x, y);
                self.place.buttons = buttons;
            }
            _ => {}
        }
        self.waiting.push_back((self.step, (o.len() <= STEP_MAX).then(|| o[1..].to_vec()), now));
        self.dirty = true;
        Some(o)
    }

    /// When the next datagram goes, if one does.
    pub fn due(&self) -> Option<Instant> {
        let soon = self.same < AGAINS;
        let gap = if self.dirty {
            [QUICK_GAP, GAP, SLOW_GAP][self.pace()]
        } else if !self.waiting.is_empty() && (self.visit || soon) {
            if soon { AGAIN_STEP } else { AGAIN }
        } else if self.visit {
            if soon { AGAIN } else { ALIVE }
        } else {
            return None;
        };
        Some(self.sent + gap)
    }

    /// The datagrams go nowhere and the channel is quick: the mouse's own reports go on it as they
    /// are, as to a device that takes no datagrams. Once the last position is on it: they come after.
    fn by_lines(&self) -> bool {
        self.deaf && !self.dirty && !self.takes.is_zero() && self.takes <= CHANNEL_QUICK
    }

    fn pace(&self) -> usize {
        match self.takes {
            Duration::ZERO => 1,
            t if self.deaf && t <= CHANNEL_QUICK => 0,
            t if t > SLOW && self.heard.is_some() => 2,
            t if t > QUICK => 1,
            _ => 0,
        }
    }

    /// How many went at each pace since last asked, how many were answered, and what an answer takes.
    pub fn paces(&mut self) -> ([u32; 3], u32, Duration) {
        (std::mem::take(&mut self.paces), std::mem::take(&mut self.answers), self.takes)
    }

    /// An answer over the channel took `t`: the pace goes by it while the datagrams have none.
    pub fn channel_took(&mut self, t: Duration) {
        self.smooth(t);
    }

    fn smooth(&mut self, t: Duration) {
        self.takes = if self.takes.is_zero() { t } else { (self.takes * 7 + t) / 8 };
    }

    fn gets_there(&self, now: Instant) -> bool {
        self.heard.is_some_and(|t| now.saturating_duration_since(t) < DEAF)
    }

    /// The datagram of now, and the same for the channel where that has to carry it.
    pub fn datagram(&mut self, now: Instant, channel_free: bool) -> io::Result<(Vec<u8>, Option<Vec<u8>>)> {
        let n = self.n;
        self.n += 1;
        self.deaf = !self.gets_there(now);
        let mut place = n.to_be_bytes().to_vec();
        place.extend_from_slice(&self.step.to_le_bytes());
        self.place.encode(&mut place);

        let mut o = place.clone();
        let count = o.len();
        o.push(0);
        // Only what follows the last one it has: past one that is not here it could take none.
        for (_, step, _) in &self.waiting {
            let Some(step) = step else { break };
            if usize::from(o[count]) == STEPS || o.len() + 2 + step.len() + TAG_LEN > MAX_DATAGRAM {
                break;
            }
            o.extend_from_slice(&(step.len() as u16).to_le_bytes());
            o.extend_from_slice(step);
            o[count] += 1;
        }
        self.seal.skip_to(n);
        self.seal.seal(&n.to_be_bytes(), &mut o, 8)?;

        if self.dirty {
            self.paces[self.pace()] += 1;
        }
        self.same = if self.dirty { 0 } else { self.same.saturating_add(1) };
        let late = self.dirty || now.saturating_duration_since(self.by_channel) >= DEAF;
        let by_channel = (!self.gets_there(now) && channel_free && late).then(|| {
            self.by_channel = now;
            let mut m = vec![0x0c];
            m.extend_from_slice(&place);
            m
        });
        // A channel that is full keeps it for the next time.
        self.dirty = self.dirty && by_channel.is_none() && !self.gets_there(now);
        self.sent = now;
        self.asked.push_back((n, now));
        if self.asked.len() > 64 {
            self.asked.pop_front();
        }
        Ok((o, by_channel))
    }

    /// How long a step (a button, a key) took at most to be heard of; one that still waits too.
    pub fn slowest(&mut self, now: Instant) -> Duration {
        let waits = self.waiting.front().map_or(Duration::ZERO, |(_, _, t)| now.saturating_duration_since(*t));
        std::mem::take(&mut self.slowest).max(waits)
    }

    /// Steps not heard of yet.
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// Whether the datagrams get there, by the last answer.
    pub fn works(&self, now: Instant) -> bool {
        self.gets_there(now)
    }

    /// An answer; `None` for anything that is not a newer one of the device's.
    pub fn answered(&mut self, d: &mut [u8], now: Instant) -> Option<Answer> {
        let n = u64::from_be_bytes(d.get(..8)?.try_into().ok()?);
        if n <= self.heard_n || n >= 1 << 32 {
            return None;
        }
        self.open.skip_to(n);
        let (head, body) = d.split_at_mut(8);
        let p = self.open.open(head, body)?;
        let (step, of) = (u32::from_le_bytes(p.get(..4)?.try_into().ok()?), u64::from_be_bytes(p.get(4..12)?.try_into().ok()?));
        self.heard_n = n;
        self.answers += 1;
        self.heard = Some(now);
        self.deaf = false;
        while let Some((s, _, since)) = self.waiting.front()
            && step.wrapping_sub(*s) < 1 << 31
        {
            self.slowest = self.slowest.max(now.saturating_duration_since(*since));
            self.waiting.pop_front();
        }
        let took = self.asked.iter().position(|(a, _)| *a == of).map(|i| {
            let (_, at) = self.asked[i];
            self.asked.drain(..=i);
            now.saturating_duration_since(at)
        });
        if let Some(t) = took {
            self.smooth(t);
        }
        Some(Answer { took })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::channel::Which;

    fn keys() -> Keys {
        Keys { device: [1; 32], desktop: [2; 32], motion_device: [3; 32], motion_desktop: [4; 32] }
    }

    fn mv(buttons: u8, dx: i32, dy: i32) -> ToDevice {
        ToDevice::Move { buttons, dx, dy, wheel: 0, pan: 0 }
    }

    fn press(buttons: u8) -> ToDevice {
        ToDevice::Press { buttons, lines: format!("b{buttons}\n") }
    }

    /// The app's end ([`UniversalMotion.kt`]), as little of it as a test needs.
    pub(crate) struct Taker {
        open: Gcm,
        seal: Gcm,
        /// The last datagram; the last position, whichever way it came.
        heard: u64,
        last: u64,
        n: u64,
        pub done: u32,
        pub place: (i32, i32),
        pub steps: Vec<Vec<u8>>,
    }

    impl Taker {
        pub(crate) fn new(k: &Keys) -> Self {
            Self { open: Gcm::new(&k.motion_desktop), seal: Gcm::new(&k.motion_device), heard: 0, last: 0, n: 0, done: 0, place: (0, 0), steps: Vec::new() }
        }

        pub(crate) fn step(&mut self, s: &[u8]) {
            if u32::from_le_bytes(s[..4].try_into().unwrap()) == self.done + 1 {
                self.go(&s[4..]);
                self.done += 1;
                self.steps.push(s[4 + PLACE_LEN..].to_vec());
            }
        }

        fn go(&mut self, p: &[u8]) {
            if p[0] == 1 {
                let i = |a: usize| i32::from_le_bytes(p[a..a + 4].try_into().unwrap());
                self.place = (i(2) / FINE as i32, i(6) / FINE as i32);
            }
        }

        pub(crate) fn place(&mut self, p: &[u8]) {
            let n = u64::from_be_bytes(p[..8].try_into().unwrap());
            if n > self.last && u32::from_le_bytes(p[8..12].try_into().unwrap()) == self.done {
                self.last = n;
                self.go(&p[12..]);
            }
        }

        pub(crate) fn datagram(&mut self, d: &[u8]) -> Option<Vec<u8>> {
            let mut d = d.to_vec();
            let n = u64::from_be_bytes(d[..8].try_into().unwrap());
            if n <= self.heard {
                return None;
            }
            self.open.skip_to(n);
            let (head, body) = d.split_at_mut(8);
            let p = self.open.open(head, body)?.to_vec();
            let mut at = 5 + PLACE_LEN;
            for _ in 0..p[4 + PLACE_LEN] {
                let len = u16::from_le_bytes([p[at], p[at + 1]]) as usize;
                self.step(&p[at + 2..at + 2 + len].to_vec());
                at += 2 + len;
            }
            self.place(&[&head[..], &p[..4 + PLACE_LEN]].concat());
            self.heard = n;
            self.n += 1;
            let mut a = self.n.to_be_bytes().to_vec();
            a.extend_from_slice(&self.done.to_le_bytes());
            a.extend_from_slice(&n.to_be_bytes());
            self.seal.skip_to(self.n);
            self.seal.seal(&self.n.to_be_bytes(), &mut a, 8).unwrap();
            Some(a)
        }
    }

    #[test]
    fn a_lost_datagram_is_made_good_by_the_next_and_a_late_one_says_nothing() {
        let (k, now) = (keys(), Instant::now());
        let (mut pc, mut app) = (Motion::new(&k, 34, now), Taker::new(&k));
        let mut all = Vec::new();
        for i in 0..5 {
            assert!(pc.take(mv(0, 10, -3), now + STOPPED_GAP * i).is_none(), "motion is no step");
            all.push(pc.datagram(now, false).unwrap().0);
        }
        assert!(app.datagram(&all[0]).is_some());
        assert!(app.datagram(&all[4]).is_some());
        assert_eq!(app.place, (50, -15));
        assert!(app.datagram(&all[2]).is_none(), "late");
        assert!(app.datagram(&all[4]).is_none(), "again");
        let mut bad = pc.datagram(now, false).unwrap().0;
        bad[12] ^= 1;
        assert!(app.datagram(&bad).is_none(), "changed");
        assert_eq!(app.place, (50, -15));
    }

    #[test]
    fn a_press_comes_where_it_was_whichever_way_is_first() {
        let (k, now) = (keys(), Instant::now());
        // The channel stuck: the datagrams bring the press, and it is not taken twice.
        let (mut pc, mut app) = (Motion::new(&k, 34, now), Taker::new(&k));
        pc.take(mv(0, 100, 0), now);
        let _lost = pc.datagram(now, false).unwrap();
        let on_channel = pc.take(press(1), now).expect("a step");
        assert!(pc.take(mv(1, 7, 0), now + STOPPED_GAP).is_none());
        let answer = app.datagram(&pc.datagram(now, false).unwrap().0).unwrap();
        assert_eq!((app.steps.len(), app.place), (1, (107, 0)));
        app.step(&on_channel[1..]);
        assert_eq!(app.steps.len(), 1, "once");
        pc.answered(&mut answer.clone(), now).unwrap();
        assert!(pc.waiting.is_empty(), "heard of");
        assert!(pc.answered(&mut answer.clone(), now).is_none(), "an old answer");

        // The datagrams lost: motion after the press waits for it.
        let (mut pc, mut app) = (Motion::new(&k, 34, now), Taker::new(&k));
        pc.take(mv(0, 100, 0), now);
        let long = ToDevice::HidOpen { which: Which::Mouse, lines: "x".repeat(1000) };
        let open = pc.take(long, now).unwrap();
        pc.take(press(1), now);
        pc.take(mv(1, 7, 0), now + STOPPED_GAP);
        app.datagram(&pc.datagram(now, false).unwrap().0).unwrap();
        assert_eq!((app.place, app.steps.len()), ((0, 0), 0), "too long for here, and nothing overtakes it");
        app.step(&open[1..]);
        app.datagram(&pc.datagram(now, false).unwrap().0).unwrap();
        assert_eq!(app.place, (100, 0), "where it was opened");
    }

    #[test]
    fn the_channel_has_the_positions_until_the_datagrams_are_answered() {
        let (k, t) = (keys(), Instant::now());
        let (mut pc, mut app) = (Motion::new(&k, 34, t), Taker::new(&k));
        assert!(pc.due().is_none(), "nothing to say before a visit");
        pc.take(ToDevice::Enter, t).unwrap();
        pc.take(mv(0, 5, 0), t + STOPPED_GAP * 1);
        let (_, m) = pc.datagram(t, false).unwrap();
        assert!(m.is_none(), "the channel is full");
        assert_eq!(pc.due(), Some(t + GAP), "and what is new is not forgotten");
        let (d, m) = pc.datagram(t, true).unwrap();
        app.step(&{ let mut s = 1u32.to_le_bytes().to_vec(); s.extend_from_slice(&[0; PLACE_LEN]); s.push(1); s });
        app.place(&m.expect("by the channel")[1..]);
        assert_eq!(app.place, (5, 0));
        // The same one came by the channel first: it says nothing new, and is answered.
        let a = app.datagram(&d).unwrap();
        assert_eq!(app.place, (5, 0));
        assert_eq!(pc.answered(&mut a.clone(), t + GAP).unwrap().took, Some(GAP));
        pc.take(mv(0, 5, 0), t + STOPPED_GAP * 2);
        assert!(pc.datagram(t + GAP, true).unwrap().1.is_none(), "answered: the datagrams do");
        assert_eq!(pc.due(), Some(t + GAP + AGAIN));
        pc.take(mv(0, 5, 0), t + STOPPED_GAP * 3);
        assert!(pc.datagram(t + DEAF * 2, true).unwrap().1.is_some(), "deaf again");
    }

    /// Datagrams that go nowhere do not make a quick network a slow one.
    #[test]
    fn on_the_channel_alone_the_pace_goes_by_what_it_takes() {
        let (k, t) = (keys(), Instant::now());
        let mut pc = Motion::new(&k, 34, t);
        pc.take(ToDevice::Enter, t).unwrap();
        let gap = |pc: &Motion| pc.due().unwrap() - t;
        assert_eq!(gap(&pc), GAP, "not known yet");
        for ms in [5, 15, 25, 12] {
            pc.channel_took(Duration::from_millis(ms));
            assert_eq!(gap(&pc), QUICK_GAP);
        }
        for _ in 0..8 {
            pc.channel_took(Duration::from_millis(80));
        }
        assert_eq!(gap(&pc), GAP, "as it was in a bad one");
    }

    /// What went as a report is no part of the way: it would be made twice.
    #[test]
    fn on_a_quick_channel_alone_the_reports_go_as_they_are() {
        let (k, t) = (keys(), Instant::now());
        let (mut pc, mut app) = (Motion::new(&k, 34, t), Taker::new(&k));
        let step = pc.take(ToDevice::Enter, t).unwrap();
        app.step(&step[1..]);
        assert!(pc.take(mv(0, 5, 0), t).is_none(), "not known yet");
        pc.channel_took(Duration::from_millis(5));
        assert!(pc.take(mv(0, 5, 0), t).is_none(), "a position waits to go before it");
        let (d, m) = pc.datagram(t, true).unwrap();
        app.place(&m.unwrap()[1..]);
        assert_eq!(app.place, (10, 0));
        assert_eq!(pc.take(mv(0, 7, 0), t), Some(mv(0, 7, 0).encode()));
        // One is answered: the datagrams have it from here on.
        let a = app.datagram(&d).unwrap();
        pc.answered(&mut a.clone(), t).unwrap();
        assert!(pc.take(mv(0, 3, 0), t + STOPPED_GAP).is_none());
        let (d, m) = pc.datagram(t, true).unwrap();
        assert!(m.is_none());
        app.datagram(&d).unwrap();
        assert_eq!(app.place, (13, 0));
        // Deaf again, and slow: positions, by the channel.
        let late = t + DEAF * 2;
        pc.take(mv(0, 1, 0), late);
        assert!(pc.datagram(late, true).unwrap().1.is_some());
        for _ in 0..12 {
            pc.channel_took(Duration::from_millis(90));
        }
        assert!(pc.take(mv(0, 2, 0), late + STOPPED_GAP).is_none());
    }

    /// Merged or not, how long the hand took is told; a rest is not.
    #[test]
    fn the_time_the_hand_took_goes_with_the_way() {
        let (k, t) = (keys(), Instant::now());
        let mut pc = Motion::new(&k, 34, t);
        for at in [0, 4, 8, 20, 500, 504] {
            pc.take(mv(0, 1, 0), t + Duration::from_millis(at));
        }
        assert_eq!((pc.place.at, pc.place.ms), (At::Way(6 * 16, 0), 4 + 4 + 4 + 12 + 4 + 4));
        // 2000 px/s: 1 + 1500 / 2500 * 2. The slowest setting makes them 595.
        for (setting, gain) in [(0, 2.2), (-7, 1.0757)] {
            let mut pc = Motion::new(&k, 34, t);
            pc.speed(Some(setting));
            for i in 0..100 {
                pc.take(mv(0, 8, 0), t + Duration::from_millis(4 * i));
            }
            let At::Way(x, _) = pc.place.at else { panic!() };
            let whole = 8.0 * 99.0 * gain + 8.0;
            assert!((x as f32 / FINE - whole).abs() < 2.0, "{x} {whole}");
        }
    }

    /// `UniversalMotionTest.kt` opens the same one.
    #[test]
    fn a_datagram_is_as_the_app_reads_it() {
        let (k, now) = (keys(), Instant::now());
        let mut pc = Motion::new(&k, 34, now);
        pc.take(ToDevice::Move { buttons: 0, dx: 300, dy: -2, wheel: -1, pan: 0 }, now);
        pc.take(press(1), now).unwrap();
        pc.take(ToDevice::Move { buttons: 1, dx: 1, dy: 1, wheel: 0, pan: 2 }, now + STOPPED_GAP);
        let d: String = pc.datagram(now, false).unwrap().0.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(d, VECTOR);
    }

    const VECTOR: &str = "000000000000000137fdbdbbe4eb3c7f33de7d4ed7ccbdc452024bc97ca3d5afc26157c393c0c71c1e74f9c87ca793f743a008f3311bd8a2f1adc6cb6ed38f2c9523fda28f217cdf49c00110538487df";
}
