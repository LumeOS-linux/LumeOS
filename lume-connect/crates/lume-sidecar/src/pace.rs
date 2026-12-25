//! How fast the picture may go out when the way is long: over the relay (`relay`). At home nothing
//! paces it.
//!
//! What waits in the relay, in its proxy and in the kernels is time the person sees. The only end
//! that knows what arrived is the device, so it says how many bytes it has read
//! (`FrameType::Ack`), and a frame is taken from the screen only when what is still on its way is
//! small. A frame not taken costs nothing: the next one has all that changed meanwhile, and no
//! later frame was made from it.
//!
//! The rate follows the delay ([`Pace::acked`]), between [`Limits`]; when a frame takes too long
//! to go out at that rate, or at what the way carries if that is less, the picture gets coarser ([`Pace::coarse`]), and sharp again once the
//! screen is still.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::crypt::TAG_LEN;
use crate::protocol::HEADER_LEN;

/// What a frame's record has besides its picture: its length and its tag, the frame's header, and
/// the `pts` and `seq` before the NAL units. The device counts whole records.
const RECORD: u64 = (4 + TAG_LEN + HEADER_LEN + 12) as u64;
/// No more frames than this over the relay.
const FRAME: Duration = Duration::from_millis(33);
/// What may wait on the way, besides the way's own time.
const QUEUE: Duration = Duration::from_millis(100);
/// Never so little that one small frame waits for the one before.
const LEAST_WINDOW: u64 = 24 * 1024;
/// A frame that needs longer than this to go out is too fine for the way; under the other one,
/// there is room for a finer one.
const TOO_SLOW: Duration = Duration::from_millis(66);
const ROOMY: Duration = Duration::from_millis(30);
/// A change of coarseness makes the encoder start over with a keyframe: not often.
const COARSE_EVERY: Duration = Duration::from_secs(3);
pub const COARSEST: u32 = 4;
/// How much each step of [`Pace::coarse`] adds to the encoder's quantizer.
pub const QP_STEP: u32 = 4;
/// The screen is still after this long without a frame.
const STILL: Duration = Duration::from_millis(700);

/// In kbit/s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub least: u32,
    pub first: u32,
    pub most: u32,
}

pub const RELAY: Limits = Limits { least: 1_500, first: 4_000, most: 8_000 };

struct State {
    limits: Limits,
    kbps: f64,
    sent: u64,
    acked: u64,
    /// `sent` after each write and when, for those not acknowledged yet.
    out: VecDeque<(u64, Instant)>,
    /// The least a write took to be acknowledged. Never forgotten: the least of the last while
    /// would have our own queue in it, and make room for a longer one. Another network is another
    /// connection.
    least_delay: Option<Duration>,
    /// In kbit/s, what the way was seen to carry while something waited on it; none before that.
    carries: Option<f64>,
    /// Since when, and from which byte on, that is being measured.
    seen_from: (Instant, u64),
    changed: Instant,
    /// The next frame waits until then: the last one is still being paid for.
    due: Instant,
    /// How long the last frames took to go out at the rate of then or, where the way carried less,
    /// at what it did; smoothed.
    frame_time: Duration,
    coarse: u32,
    coarse_at: Instant,
    last_sent: Instant,
}

pub struct Pace {
    state: Mutex<State>,
    moved: Condvar,
}

impl Pace {
    pub fn new(limits: Limits) -> Self {
        Self::at(limits, Instant::now())
    }

    fn at(limits: Limits, now: Instant) -> Self {
        Self {
            state: Mutex::new(State {
                limits,
                kbps: limits.first as f64,
                sent: 0,
                acked: 0,
                out: VecDeque::new(),
                least_delay: None,
                carries: None,
                seen_from: (now, 0),
                changed: now,
                due: now,
                frame_time: Duration::ZERO,
                coarse: 0,
                coarse_at: now,
                last_sent: now,
            }),
            moved: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// From here on at the least rate: the month's allowance is spent.
    pub fn spare(&self) {
        let mut s = self.lock();
        s.limits.most = s.limits.least;
        s.kbps = s.limits.least as f64;
    }

    /// A video frame whose picture has `picture` bytes goes out now.
    pub fn sending(&self, picture: usize) {
        self.lock().sending(picture as u64 + RECORD, Instant::now());
    }

    /// The device has read `total` bytes of video records since the session began.
    pub fn acked(&self, total: u64) {
        self.lock().acked(total, Instant::now());
        self.moved.notify_all();
    }

    /// Waits until another frame may be taken; false when `stop` came first.
    pub fn wait(&self, stop: &AtomicBool) -> bool {
        let mut s = self.lock();
        loop {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            let Some(left) = s.left(Instant::now()) else {
                return true;
            };
            s = self
                .moved
                .wait_timeout(s, left.min(Duration::from_millis(100)))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// 0 for the best picture, up to [`COARSEST`].
    pub fn coarse(&self) -> u32 {
        self.lock().coarse
    }

    /// Whether the screen is still and what it shows is coarse: once, and it is to be sent again.
    pub fn sharpen(&self) -> bool {
        self.lock().sharpen(Instant::now())
    }

    pub fn kbps(&self) -> u32 {
        self.lock().kbps as u32
    }
}

impl State {
    fn time_of(&self, bytes: u64) -> Duration {
        Duration::from_secs_f64(bytes as f64 * 8.0 / (self.kbps * 1000.0))
    }

    fn window(&self) -> u64 {
        let way = self.least_delay.unwrap_or(QUEUE) + QUEUE;
        // A little more than it carried, or it would never be seen to carry more.
        let kbps = self.carries.map_or(self.kbps, |c| self.kbps.min(c * 1.25));
        ((kbps * 125.0 * way.as_secs_f64()) as u64).max(LEAST_WINDOW)
    }

    fn sending(&mut self, bytes: u64, now: Instant) {
        self.sent += bytes;
        self.out.push_back((self.sent, now));
        let takes = self.time_of(bytes);
        self.due = self.due.max(now) + takes.max(FRAME);
        self.last_sent = now;
        let slower = self.carries.map_or(1.0, |c| (self.kbps / c.max(1.0)).max(1.0));
        self.frame_time = (self.frame_time * 7 + takes.mul_f64(slower)) / 8;
        if now - self.coarse_at < COARSE_EVERY {
            return;
        }
        let next = if self.frame_time > TOO_SLOW {
            (self.coarse + 1).min(COARSEST)
        } else if self.frame_time < ROOMY {
            self.coarse.saturating_sub(1)
        } else {
            self.coarse
        };
        self.set_coarse(next, now);
    }

    fn set_coarse(&mut self, next: u32, now: Instant) {
        if next != self.coarse {
            self.coarse = next;
            self.coarse_at = now;
            self.frame_time = (TOO_SLOW + ROOMY) / 2;
        }
    }

    fn acked(&mut self, total: u64, now: Instant) {
        // Never back, and never more than was sent.
        self.acked = total.clamp(self.acked, self.sent);
        let mut delay = None;
        while let Some(&(end, at)) = self.out.front().filter(|(end, _)| *end <= self.acked) {
            let _ = end;
            delay = Some(now - at);
            self.out.pop_front();
        }
        let Some(delay) = delay else { return };
        let least = self.least_delay.map_or(delay, |d| d.min(delay));
        self.least_delay = Some(least);

        let waited = delay - least;
        if waited <= QUEUE {
            self.seen_from = (now, self.acked);
            self.carries = self.carries.map(|c| c * 1.05);
        } else if now - self.seen_from.0 >= Duration::from_millis(200) {
            let bits = (self.acked - self.seen_from.1) as f64 * 8.0;
            let kbps = bits / 1000.0 / (now - self.seen_from.0).as_secs_f64();
            self.carries = Some(self.carries.map_or(kbps, |c| (c + kbps) / 2.0));
            self.seen_from = (now, self.acked);
        }
        let since = now - self.changed;
        let (least_kbps, most_kbps) = (self.limits.least as f64, self.limits.most as f64);
        if waited > QUEUE * 2 && since > Duration::from_millis(500) {
            self.kbps = (self.kbps * 0.7).max(least_kbps);
            self.changed = now;
        } else if waited < QUEUE / 2 && since > Duration::from_secs(1) {
            // Only what was in use says that more would fit.
            if self.due + Duration::from_millis(200) > now {
                self.kbps = (self.kbps * 1.1).min(most_kbps);
            }
            self.changed = now;
        }
    }

    /// How long until a frame may be taken; none when it may now.
    fn left(&self, now: Instant) -> Option<Duration> {
        if self.sent - self.acked > self.window() {
            return Some(Duration::from_millis(100));
        }
        // One frame ahead: a keyframe is paid for by those after it, but not for ever.
        let until = self.due.checked_sub(FRAME).unwrap_or(self.due);
        until.checked_duration_since(now).filter(|d| !d.is_zero())
    }

    fn sharpen(&mut self, now: Instant) -> bool {
        if self.coarse == 0 || now - self.last_sent < STILL || self.sent != self.acked {
            return false;
        }
        self.set_coarse(0, now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A way with a rate and a delay, and an endless supply of frames of `frame` bytes.
    /// Gives the most a frame waited over the way's own delay, after `settle`.
    fn run(s: &mut State, t0: Instant, kbps: f64, way: Duration, frame: u64, secs: u64, settle: u64) -> (Duration, u64) {
        let mut arrivals: VecDeque<(Instant, u64, Instant)> = VecDeque::new();
        let mut free = t0;
        let (mut worst, mut frames) = (Duration::ZERO, 0);
        let mut now = t0;
        while now < t0 + Duration::from_secs(secs) {
            now += Duration::from_millis(1);
            while arrivals.front().is_some_and(|(at, ..)| *at <= now) {
                let (_, total, sent_at) = arrivals.pop_front().unwrap();
                s.acked(total, now);
                if now > t0 + Duration::from_secs(settle) {
                    worst = worst.max((now - sent_at).saturating_sub(way));
                }
            }
            if s.left(now).is_none() {
                s.sending(frame, now);
                frames += 1;
                free = free.max(now) + Duration::from_secs_f64(frame as f64 * 8.0 / (kbps * 1000.0));
                arrivals.push_back((free + way, s.sent, now));
            }
        }
        (worst, frames)
    }

    fn state(now: Instant) -> State {
        Pace::at(RELAY, now).state.into_inner().unwrap()
    }

    #[test]
    fn on_a_good_way_the_rate_goes_up_to_the_most_and_no_more() {
        let t0 = Instant::now();
        let mut s = state(t0);
        let (worst, _) = run(&mut s, t0, 50_000.0, Duration::from_millis(60), 30_000, 30, 5);
        assert_eq!(s.kbps, 8_000.0);
        assert!(worst < Duration::from_millis(50), "{worst:?}");
        let used = s.sent as f64 * 8.0 / 30.0 / 1000.0;
        assert!(used < 8_300.0, "{used}");
    }

    #[test]
    fn on_a_narrow_way_nothing_piles_up() {
        let t0 = Instant::now();
        let mut s = state(t0);
        let (worst, frames) = run(&mut s, t0, 2_000.0, Duration::from_millis(80), 20_000, 40, 10);
        assert!(worst < Duration::from_millis(600), "{worst:?}");
        assert!(frames > 200, "{frames}");
        assert!(s.coarse > 0);
    }

    #[test]
    fn narrower_than_the_least_the_window_still_holds() {
        let t0 = Instant::now();
        let mut s = state(t0);
        let (worst, frames) = run(&mut s, t0, 500.0, Duration::from_millis(80), 20_000, 60, 20);
        assert_eq!(s.kbps, 1_500.0);
        assert!(worst < Duration::from_millis(1_500), "{worst:?}");
        assert!(frames > 60, "{frames}");
    }

    /// Of the frames a way loses too much to carry at the least rate, more and coarser ones.
    #[test]
    fn what_the_way_carries_says_how_coarse() {
        let t0 = Instant::now();
        let mut s = state(t0);
        run(&mut s, t0, 450.0, Duration::from_millis(80), 7_400, 30, 0);
        assert_eq!((s.kbps, s.coarse), (1_500.0, COARSEST));
        // The same frames where the least rate fits, as with the month's allowance spent.
        let mut s = state(t0);
        (s.limits.most, s.kbps, s.coarse) = (1_500, 1_500.0, 3);
        run(&mut s, t0, 20_000.0, Duration::from_millis(40), 7_400, 30, 0);
        assert_eq!(s.coarse, 3);
    }

    /// The way gets narrow and then good again: the queue goes, and the rate comes back.
    #[test]
    fn after_a_bad_stretch_it_comes_back() {
        let t0 = Instant::now();
        let mut s = state(t0);
        run(&mut s, t0, 600.0, Duration::from_millis(80), 20_000, 60, 0);
        let t1 = t0 + Duration::from_secs(60);
        s.acked(s.sent, t1);
        let (worst, _) = run(&mut s, t1, 50_000.0, Duration::from_millis(80), 20_000, 60, 30);
        assert!(s.kbps > 4_000.0, "{}", s.kbps);
        assert!(worst < Duration::from_millis(100), "{worst:?}");
    }

    #[test]
    fn a_still_screen_gets_sharp_once() {
        let t0 = Instant::now();
        let mut s = state(t0);
        s.coarse = 2;
        s.sending(10_000, t0);
        let later = t0 + Duration::from_secs(2);
        assert!(!s.sharpen(later), "not while something is on its way");
        s.acked(s.sent, t0 + Duration::from_millis(90));
        assert!(!s.sharpen(t0 + Duration::from_millis(500)));
        assert!(s.sharpen(later));
        assert!(!s.sharpen(later));
    }

    #[test]
    fn what_the_device_says_is_never_more_than_was_sent() {
        let now = Instant::now();
        let mut s = state(now);
        s.sending(5_000, now);
        s.acked(u64::MAX, now);
        assert_eq!(s.acked, s.sent);
        s.acked(3, now);
        assert_eq!(s.acked, s.sent);
    }

    #[test]
    fn spent_it_stays_at_the_least() {
        let t0 = Instant::now();
        let p = Pace::at(RELAY, t0);
        p.spare();
        let mut s = p.state.into_inner().unwrap();
        run(&mut s, t0, 50_000.0, Duration::from_millis(40), 20_000, 20, 5);
        assert_eq!(s.kbps, 1_500.0);
    }

    #[test]
    fn a_stop_ends_the_wait() {
        let p = Pace::new(RELAY);
        p.sending(4 << 20);
        assert!(!p.wait(&AtomicBool::new(true)));
    }
}
