// SPDX-License-Identifier: GPL-3.0-or-later
//! The FPS HUD's arithmetic (modules/fps/FpsHud.qml): frame timestamps of
//! one output in, the numbers and the graph's bars out. No clock and no
//! drawing here: the HUD's widget (lume-bar surfaces/fps.rs) feeds it one
//! [`Meter::frame`] per frame its own surface is given.

use std::collections::VecDeque;

/// The graph's bars: one per frame, overwritten in a sweep.
pub const BARS: usize = 104;
/// Frames held back by the de-jitter.
const HELD: usize = 4;
/// The numbers move every half window and cover two of them (ms).
const HALF_WINDOW: f64 = 500.0;

/// What the HUD shows, over the last second or so.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    pub fps: f64,
    pub avg_ms: f64,
    pub worst_ms: f64,
    /// Vblanks missed.
    pub missed: u32,
    /// The most CPU time the shell's main thread took between two frames.
    pub shell_worst_ms: f64,
}

#[derive(Debug, Clone, Copy, Default)]
struct Half {
    n: u32,
    sum: f64,
    max: f64,
    missed: u32,
    shell_max: f64,
}

#[derive(Debug, Clone)]
pub struct Meter {
    period: f64,
    /// The last frame's time and the thread's CPU time then (ms).
    last: Option<(f64, f64)>,
    held: VecDeque<f64>,
    cur: Half,
    prev: Half,
    stats: Option<Stats>,
    bars: [f32; BARS],
    head: usize,
}

impl Meter {
    pub fn new(refresh_hz: f64) -> Meter {
        Meter {
            period: 1000.0 / refresh_hz,
            last: None,
            held: VecDeque::with_capacity(HELD + 1),
            cur: Half::default(),
            prev: Half::default(),
            stats: None,
            bars: [0.0; BARS],
            head: 0,
        }
    }

    /// One refresh period (ms).
    pub fn period(&self) -> f64 {
        self.period
    }

    /// A frame longer than this missed at least one vblank.
    pub fn late(&self) -> f64 {
        self.period * 1.5
    }

    /// None until the first half second is in.
    pub fn stats(&self) -> Option<Stats> {
        self.stats
    }

    /// Frame times (ms, 0 = none yet) and the next one to be written.
    pub fn bars(&self) -> (&[f32; BARS], usize) {
        (&self.bars, self.head)
    }

    /// A frame at `now`, the main thread having used `cpu` so far (both ms,
    /// from any origin). The same instant twice is one frame.
    ///
    /// DE-JITTER: `now` is when the main thread got to the frame, not when
    /// it was presented. A busy thread gives a long gap and then one much
    /// too short; no output presents two frames half a period apart, so a
    /// gap that short is the time of the late one before it: it gets a full
    /// period, taken back from the late gaps still held, newest first. The
    /// total is conserved (fps does not move). A real stall has no short
    /// gap after it and stays as measured.
    pub fn frame(&mut self, now: f64, cpu: f64) {
        let Some((last, last_cpu)) = self.last else {
            self.last = Some((now, cpu));
            return;
        };
        let mut gap = now - last;
        if gap <= 0.0 {
            return;
        }
        self.last = Some((now, cpu));
        self.cur.shell_max = self.cur.shell_max.max(cpu - last_cpu);
        if gap < self.period * 0.6 && !self.held.is_empty() {
            let mut deficit = self.period - gap;
            for held in self.held.iter_mut().rev() {
                let take = (*held - self.period).clamp(0.0, deficit);
                *held -= take;
                deficit -= take;
            }
            gap = self.period - deficit;
        }
        self.held.push_back(gap);
        if self.held.len() > HELD
            && let Some(gap) = self.held.pop_front()
        {
            self.commit(gap);
        }
    }

    fn commit(&mut self, gap: f64) {
        self.bars[self.head] = gap as f32;
        self.head = (self.head + 1) % BARS;
        let late = self.late();
        let cur = &mut self.cur;
        cur.n += 1;
        cur.sum += gap;
        cur.max = cur.max.max(gap);
        if gap > late {
            cur.missed += ((gap / self.period).round() as u32).saturating_sub(1).max(1);
        }
        if cur.sum < HALF_WINDOW {
            return;
        }
        let (cur, prev) = (std::mem::take(&mut self.cur), self.prev);
        let (n, sum) = (f64::from(cur.n + prev.n), cur.sum + prev.sum);
        self.stats = Some(Stats {
            fps: n * 1000.0 / sum,
            avg_ms: sum / n,
            worst_ms: cur.max.max(prev.max),
            missed: cur.missed + prev.missed,
            shell_worst_ms: cur.shell_max.max(prev.shell_max),
        });
        self.prev = cur;
    }
}

/// CPU time the calling thread has used (ms).
pub fn thread_cpu_ms() -> f64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `t` is a valid timespec for the call to fill.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) } != 0 {
        return 0.0;
    }
    t.tv_sec as f64 * 1000.0 + t.tv_nsec as f64 / 1e6
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds gaps (in periods of a 100 Hz output) and gives the stats.
    fn run(gaps: impl IntoIterator<Item = f64>) -> Meter {
        let mut m = Meter::new(100.0);
        let mut now = 5.0;
        m.frame(now, 0.0);
        for g in gaps {
            now += g * 10.0;
            m.frame(now, 0.0);
        }
        m
    }

    #[test]
    fn a_steady_output_reads_its_refresh_rate() {
        let s = run([1.0; 200]).stats().unwrap();
        assert!((s.fps - 100.0).abs() < 0.01 && (s.avg_ms - 10.0).abs() < 0.001, "{s:?}");
        assert_eq!(s.missed, 0);
        assert!((s.worst_ms - 10.0).abs() < 0.001);
        assert_eq!(run([1.0; 10]).stats(), None);
    }

    #[test]
    fn a_stall_counts_the_vblanks_it_missed() {
        let mut gaps = vec![1.0; 60];
        gaps[20] = 4.0;
        let s = run(gaps).stats().unwrap();
        assert_eq!(s.missed, 3);
        assert!((s.worst_ms - 40.0).abs() < 0.001, "{s:?}");
    }

    #[test]
    fn a_late_delivery_is_not_a_missed_frame() {
        // 1.8 then 0.2: two frames on time, the first one handled late.
        let mut gaps = vec![1.0; 60];
        gaps[20] = 1.8;
        gaps[21] = 0.2;
        let s = run(gaps).stats().unwrap();
        assert_eq!(s.missed, 0, "{s:?}");
        assert!((s.fps - 100.0).abs() < 0.01, "{s:?}");
    }

    #[test]
    fn the_same_instant_twice_is_one_frame() {
        let mut m = Meter::new(100.0);
        for i in 0..200 {
            m.frame(f64::from(i) * 10.0, 0.0);
            m.frame(f64::from(i) * 10.0, 0.0);
        }
        assert!((m.stats().unwrap().fps - 100.0).abs() < 0.01);
    }

    #[test]
    fn the_shells_own_work_is_the_worst_between_two_frames() {
        let mut m = Meter::new(100.0);
        let mut cpu = 0.0;
        for i in 0..80 {
            cpu += if i == 30 { 70.0 } else { 1.0 };
            m.frame(f64::from(i) * 10.0, cpu);
        }
        assert!((m.stats().unwrap().shell_worst_ms - 70.0).abs() < 0.001);
    }

    #[test]
    fn the_sweep_wraps() {
        let m = run([1.0; BARS + 9]);
        let (bars, head) = m.bars();
        assert_eq!(head, 5);
        assert!(bars.iter().all(|b| *b > 0.0));
    }
}
