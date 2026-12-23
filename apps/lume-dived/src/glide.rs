//! Gradual scrolling.
//!
//! A wheel event is a jump: ten of them sent back to back (traced live: 10 steps in 17 ms) threw
//! the page to its end at once, however small each one was. So Dive scrolls like a hand does: many
//! small moves, one per frame, speeding up and slowing down. Distances are in pixels of the page.
//!
//! While it moves, the position of a few elements tells how far the page really went and when it
//! can go no further. It stops when the user talks, presses Stop or takes the mouse.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use lume_wm::{DiveInputOp, DiveReason, InputRefused};
use serde_json::json;
use tokio::sync::Mutex;

use crate::actions::{POINTER_ELSEWHERE, POINTER_LEFT, refresh_scene, scene_for_lookup};
use crate::brake::{Action, Brake};
use crate::daemon::{FRONT_CHANGED, HAND_IN_BETWEEN, Pinned, OLD_SESSION, SharedState, delivered, settle_lease, take_lease, task_gen};
use lume_wm::lume_comp::{DiveFailure, classify_dive_error};
use crate::scene::{Mark, travel};
use crate::{times, trace};

const TICK: Duration = Duration::from_micros(16_667);
/// Time to reach full speed.
const RAMP_SECONDS: f64 = 0.25;
/// Slowest useful speed, so that braking always arrives.
const CREEP: f64 = 60.0;
const LOOK_EVERY: Duration = Duration::from_millis(250);
/// Looks in a row without movement that mean the page cannot go further.
const STILL_LOOKS: u32 = 3;
/// Apps animate the last move for a little longer.
const SETTLE: Duration = Duration::from_millis(220);
const MAX_GLIDE: Duration = Duration::from_secs(120);
/// Limit when the app does not tell where the page is, so nobody knows when it ends.
const MAX_BLIND: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Pace {
    /// Reading pace: a screen every few seconds.
    Slow,
    #[default]
    Normal,
    Fast,
}

impl Pace {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw {
            Some("slow") => Self::Slow,
            Some("fast") => Self::Fast,
            _ => Self::Normal,
        }
    }

    /// Pixels per second.
    const fn cruise(self) -> f64 {
        match self {
            Self::Slow => 260.0,
            Self::Normal => 1100.0,
            Self::Fast => 4000.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reach {
    /// Pixels: positive is down and right.
    By { dx: f64, dy: f64 },
    Start,
    End,
}

/// Speed along the way: up, cruise, down.
struct Motion {
    cruise: f64,
    speed: f64,
    /// `None` runs until told to stop.
    left: Option<f64>,
}

impl Motion {
    const fn new(cruise: f64, distance: Option<f64>) -> Self {
        Self { cruise, speed: 0.0, left: distance }
    }

    /// Pixels to move after `dt` seconds. `None` when it arrived.
    fn step(&mut self, dt: f64) -> Option<f64> {
        if self.left.is_some_and(|left| left < 0.5) {
            return None;
        }
        let acceleration = self.cruise / RAMP_SECONDS;
        self.speed = (self.speed + acceleration * dt).min(self.cruise);
        let Some(left) = &mut self.left else { return Some(self.speed * dt) };
        self.speed = self.speed.min((2.0 * acceleration * *left).sqrt()).max(CREEP);
        let moved = (self.speed * dt).min(*left);
        *left -= moved;
        Some(moved)
    }
}

/// How often a scroll asks whether its window is still in front, in the same place.
const STILL_THERE: Duration = Duration::from_millis(80);

/// Splits a distance into wheel units without losing the fractions. The compositor sends them in
/// eighths.
struct Wheel {
    pixels_per_unit: f64,
    owed: f64,
}

impl Wheel {
    fn units(&mut self, pixels: f64) -> f64 {
        self.owed += pixels / self.pixels_per_unit;
        let now = (self.owed * 8.0).round() / 8.0;
        self.owed -= now;
        now
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Arrived,
    /// The page cannot go further.
    Edge,
    /// The user talked or pressed Stop.
    Halted,
    /// The user has the pointer.
    Takeover,
    /// The compositor turned it down for another reason, or did not answer.
    Refused,
    /// The app did not say that it took the last of it.
    Unconfirmed,
    TooLong,
    /// Another window came in front, or this one went somewhere else.
    Left,
    /// lume-comp found the pointer over something else, and says how much went out before that.
    Astray,
}

impl Stop {
    /// Whether it ended before it got where it was to go.
    fn breaks_off(self) -> bool {
        matches!(self, Self::Halted | Self::Takeover | Self::Refused | Self::Unconfirmed | Self::Left | Self::Astray)
    }
}

/// Scrolls at `point` and says in one line what really happened.
pub async fn scroll(
    shared: &Arc<Mutex<SharedState>>,
    mut point: (f64, f64),
    only: &Pinned,
    reach: Reach,
    pace: Pace,
) -> Result<String, String> {
    // From before the door is asked for the first time, for that already counts as something the Dive does.
    let before = shared.lock().await.last_act();
    // The step before may have opened another window. An off Dive does not even ask.
    let ops = [DiveInputOp::PointerMoveAbs { x: point.0, y: point.1 }];
    let aim = Brake::admit(shared, &Action::Input { ops: &ops, only }).await?.ops;
    if let [DiveInputOp::PointerMoveAbs { x, y }] = aim[..] {
        point = (x, y);
    }
    let (halt, wm) = {
        let st = shared.lock().await;
        (Arc::clone(&st.halt), st.wm_state.clone())
    };
    // Where it is from here on: it does not go along with a window that moves.
    let place = wm.windows.iter().find(|w| w.id == only.id).map(Pinned::at).ok_or(FRONT_CHANGED)?;
    let only = &Pinned { in_front: only.in_front, seen: only.seen.clone(), ..place };
    // The generation of the task this scroll is part of: a stop before it started counts too.
    let halted_before = task_gen(shared).await;
    let scene = scene_for_lookup(shared, &wm).await;
    let marks = scene.marks_near(point);
    let (direction, distance) = match reach {
        Reach::By { dx, dy } => {
            let length = dx.hypot(dy);
            ((dx / length, dy / length), Some(length))
        }
        Reach::Start => ((0.0, -1.0), None),
        Reach::End => ((0.0, 1.0), None),
    };
    let horizontal = direction.0.abs() > direction.1.abs();

    // The lease is this scroll's alone until it gives it back (`lease_gate`).
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let turn = gate.lock_owned().await;
    // What is in front may be another one after the wait for the turn.
    if Brake::admit(shared, &Action::Input { ops: &aim, only }).await?.ops != aim {
        return Err(FRONT_CHANGED.into());
    }
    let marks_of_time = times::mine(shared).await;
    // Nobody waits for the state with the lease in hand.
    let on_its_way = shared.lock().await.way_out();
    let lease = match take_lease(shared).await {
        Ok(lease) => lease,
        Err(err) if classify_dive_error(&err) == DiveFailure::NoDiveProtocol => return Err(OLD_SESSION.into()),
        // A refusal (the user stopped, the screen is locked) is final.
        Err(err) => return Err(format!("lume-comp refused the scroll: {err}")),
    };
    let started = Instant::now();
    let view = View {
        finished: AtomicBool::new(false),
        at_edge: AtomicBool::new(false),
        blind: AtomicBool::new(marks.is_empty()),
        left: AtomicBool::new(false),
    };

    // The task was stopped, or the compositor took the controls back.
    let refused = |err: &std::io::Error| match InputRefused::reason_of(err) {
        _ if halt.load(Ordering::Acquire) != halted_before => Stop::Halted,
        Some(DiveReason::PointerElsewhere) if InputRefused::of(err).is_some_and(|r| r.counted) => Stop::Astray,
        Some(DiveReason::TargetGone | DiveReason::FocusElsewhere | DiveReason::PointerElsewhere) => Stop::Left,
        Some(DiveReason::PointerGrabbed) => Stop::Takeover,
        Some(DiveReason::NotConfirmed) if InputRefused::of(err).is_some_and(|r| r.error == HAND_IN_BETWEEN) => Stop::Takeover,
        Some(DiveReason::NotConfirmed) => Stop::Unconfirmed,
        _ => Stop::Refused,
    };
    // From here on something may have moved.
    on_its_way.fetch_add(1, Ordering::AcqRel);
    let drive = async {
        let (mut lease, _turn) = (lease, turn);
        let mut motion = Motion::new(pace.cruise(), distance);
        let mut wheel = Wheel { pixels_per_unit: scene.pixels_per_wheel_unit(), owed: 0.0 };
        let mut ticks = 0u32;
        let mut sent = 0.0;
        let mut clock = tokio::time::interval(TICK);
        clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last = Instant::now();
        let aim = DiveInputOp::PointerMoveAbs { x: point.0, y: point.1 };
        let mut answer = lease.send(vec![aim], only).await;
        let mut stop = answer.as_ref().err().map(refused);
        if answer.as_ref().err().and_then(InputRefused::of).is_none_or(|no| !no.counted || no.ops_done > 0) {
            delivered();
        }
        trace::emit(
            "input.sent",
            json!({
                "backend": "lume-comp",
                "ops": [{ "type": "glide", "reach": format!("{reach:?}"), "pace": format!("{pace:?}") }],
                "error": stop.map(|_| "the compositor refused the input"),
            }),
        );
        // One scroll is one act.
        let mut acted = false;
        // Whether the program took all of it, as far as lume-comp knows.
        let mut confirmed = true;
        while stop.is_none() {
            clock.tick().await;
            // After a stall, go on from here: catching up would be a jump.
            let dt = last.elapsed().as_secs_f64().min(0.05);
            last = Instant::now();
            stop = if halt.load(Ordering::Acquire) != halted_before {
                Some(Stop::Halted)
            } else if view.left.load(Ordering::Acquire) {
                Some(Stop::Left)
            } else if view.at_edge.load(Ordering::Acquire) {
                Some(Stop::Edge)
            } else if started.elapsed() > view.limit(distance) {
                Some(Stop::TooLong)
            } else if let Some(pixels) = motion.step(dt) {
                let units = wheel.units(pixels);
                let op = DiveInputOp::PointerScroll { dx: direction.0 * units, dy: direction.1 * units };
                sent += pixels;
                ticks += 1;
                if units != 0.0 {
                    let sent_at = Instant::now();
                    answer = lease.send(vec![op], only).await;
                    confirmed &= lease.settled() != Some(false);
                    if answer.is_ok() && !std::mem::replace(&mut acted, true) {
                        marks_of_time.acted(sent_at);
                    }
                }
                answer.as_ref().err().map(refused)
            } else {
                Some(Stop::Arrived)
            };
        }
        let stop = stop.unwrap_or(Stop::Arrived);
        // The controls go back at once, before anybody looks at how far it went.
        settle_lease(shared, lease, &answer).await;
        if stop == Stop::Astray && !acted {
            // The pointer may have moved, and nothing was scrolled: it is no act of the Dive.
            on_its_way.fetch_sub(1, Ordering::AcqRel);
            shared.lock().await.did_not_act(before);
        }
        view.finished.store(true, Ordering::Release);
        (stop, ticks, sent, acted, confirmed)
    };
    let watch = follow(shared, marks, point, horizontal, &view);
    let guard = async {
        loop {
            tokio::time::sleep(STILL_THERE).await;
            let now = Brake::admit(shared, &Action::Input { ops: &aim, only }).await;
            if !now.is_ok_and(|now| now.ops == aim) {
                return view.left.store(true, Ordering::Release);
            }
        }
    };
    tokio::pin!(drive, watch, guard);
    let mut seen = None;
    let (stop, ticks, sent, acted, confirmed) = loop {
        tokio::select! {
            biased;
            end = &mut drive => break end,
            moved = &mut watch, if seen.is_none() => seen = Some(moved),
            () = &mut guard, if !view.left.load(Ordering::Acquire) => {}
        }
    };
    let moved = match seen {
        Some(moved) => moved,
        // Taken back by the user: nothing more is looked at.
        None if stop.breaks_off() => None,
        None => watch.await,
    };

    trace::emit(
        "scroll.done",
        json!({
            "reach": format!("{reach:?}"),
            "pace": format!("{pace:?}"),
            "stop": format!("{stop:?}"),
            "sent_px": sent.round(),
            "moved_px": moved.map(f64::round),
            "ticks": ticks,
            "confirmed": confirmed,
            "ms": started.elapsed().as_millis() as u64,
        }),
    );
    if stop == Stop::Astray {
        return Err(if acted { POINTER_LEFT } else { POINTER_ELSEWHERE }.into());
    }
    let line = describe(stop, distance, moved, confirmed, direction);
    if stop.breaks_off() { Err(line) } else { Ok(line) }
}

/// What the one that scrolls and the one that watches tell each other.
struct View {
    finished: AtomicBool,
    at_edge: AtomicBool,
    /// See [`Stop::Left`].
    left: AtomicBool,
    /// Nobody knows where the page is.
    blind: AtomicBool,
}

impl View {
    fn limit(&self, distance: Option<f64>) -> Duration {
        if distance.is_none() && self.blind.load(Ordering::Acquire) { MAX_BLIND } else { MAX_GLIDE }
    }
}

/// Follows the page with a few of its elements until the scroll is `finished`. Returns how far it
/// went, or `None` when it could not be followed all the way.
async fn follow(
    shared: &Arc<Mutex<SharedState>>,
    mut marks: Vec<Mark>,
    point: (f64, f64),
    horizontal: bool,
    view: &View,
) -> Option<f64> {
    const SEARCHES: u32 = 5;
    let client = { shared.lock().await.scene_client.clone() };
    let mut last = client.positions(&marks).await;
    let mut followed = !marks.is_empty();
    let (mut moved, mut still, mut searches) = (0.0, 0, 0);
    loop {
        let wait_until = Instant::now() + LOOK_EVERY;
        while Instant::now() < wait_until && !view.finished.load(Ordering::Acquire) {
            tokio::time::sleep(TICK).await;
        }
        let over = view.finished.load(Ordering::Acquire);
        if over {
            tokio::time::sleep(SETTLE).await;
        }
        let now = client.positions(&marks).await;
        if let Some(step) = travel(&last, &now, horizontal) {
            moved += step;
            still = if step < 1.0 { still + 1 } else { 0 };
            last = now;
            searches = 0;
        } else {
            // Long lists recycle their elements, and a browser that has just opened takes a
            // moment to describe the page.
            followed = false;
            still = 0;
            if !over && searches < SEARCHES {
                searches += 1;
                marks = refresh_scene(shared, "scroll").await.marks_near(point);
                last = client.positions(&marks).await;
                view.blind.store(marks.is_empty(), Ordering::Release);
            }
        }
        let edge = still >= STILL_LOOKS;
        if edge {
            view.at_edge.store(true, Ordering::Release);
        }
        if over || edge {
            return followed.then_some(moved);
        }
    }
}

/// How a scroll ends that the app did not confirm.
pub const APP_DID_NOT_CONFIRM: &str = "the app did not confirm the last part in time, so look at the screen before you scroll again";

/// How a scroll ends that nobody could measure and that the program did not confirm: there may have been none.
pub const NOT_CONFIRMED_AT_ALL: &str = "but nobody saw it move and the app did not confirm that it got the scroll, so look at the screen before you scroll again";

/// What to tell the model. It only knows what is written here, so it must not be optimistic.
fn describe(stop: Stop, asked: Option<f64>, moved: Option<f64>, confirmed: bool, (dx, dy): (f64, f64)) -> String {
    let way = match (dx.abs() > dy.abs(), dx > 0.0, dy > 0.0) {
        (true, true, _) => "right",
        (true, false, _) => "left",
        (_, _, true) => "down",
        _ => "up",
    };
    let edge = if way == "up" || way == "left" { "start" } else { "end" };
    let far = moved.map_or_else(|| "some way".to_string(), |px| format!("{px:.0} px"));
    let short = asked.zip(moved).is_some_and(|(asked, moved)| moved < asked * 0.6);
    match stop {
        Stop::Halted => format!(
            "scrolled {way} {far}, then the user stopped it. \
             Go on only if they did not ask for something else"
        ),
        Stop::Takeover => format!(
            "scrolled {way} {far}, then stopped because the user took the mouse or the keyboard. \
             Do not scroll again unless they ask"
        ),
        Stop::Refused => format!(
            "scrolled {way} some way, then stopped: the session did not take the rest. \
             Look at the screen before you scroll again"
        ),
        Stop::Unconfirmed => format!("scrolled {way} some way, then stopped: {APP_DID_NOT_CONFIRM}"),
        Stop::Left | Stop::Astray => format!("scrolled {way} some way, then stopped: the window in front changed, or could not be read"),
        _ if moved.is_some_and(|px| px < 1.0) => {
            format!("nothing moved: it is already at the {edge}, or this spot does not scroll")
        }
        // What was measured counts more than what the program says of itself.
        _ if moved.is_none() && !confirmed => format!("scrolled {way} some way, {NOT_CONFIRMED_AT_ALL}"),
        Stop::Edge => format!("scrolled {way} {far} and reached the {edge}"),
        Stop::Arrived if short => format!("scrolled {way} {far} and reached the {edge}"),
        Stop::Arrived => format!("scrolled {way} {far}"),
        Stop::TooLong => format!("scrolled {way} {far}; there may be more"),
    }
}

/// Number that changes when whatever is moving must stop.
pub type Halt = Arc<AtomicU64>;

#[cfg(test)]
mod tests {
    use super::*;

    fn run(cruise: f64, distance: f64) -> Vec<f64> {
        let mut motion = Motion::new(cruise, Some(distance));
        std::iter::from_fn(|| motion.step(1.0 / 60.0)).take(100_000).collect()
    }

    #[test]
    fn goes_exactly_as_far_as_asked_without_jumps() {
        for (pace, distance) in [(Pace::Slow, 300.0), (Pace::Normal, 700.0), (Pace::Normal, 40.0), (Pace::Fast, 9000.0)] {
            let steps = run(pace.cruise(), distance);
            let total: f64 = steps.iter().sum();
            assert!((total - distance).abs() < 0.6, "{pace:?} {distance}: {total}");
            let biggest = steps.iter().copied().fold(0.0, f64::max);
            assert!(biggest <= pace.cruise() / 60.0 + 0.01, "{pace:?} {distance}: {biggest}");
        }
    }

    #[test]
    fn starts_and_ends_gently() {
        let steps = run(Pace::Normal.cruise(), 900.0);
        let cruise = Pace::Normal.cruise() / 60.0;
        assert!(steps[0] < cruise * 0.2 && steps[steps.len() - 1] < cruise * 0.5);
        assert!((0.8..1.6).contains(&(steps.len() as f64 / 60.0)), "{} frames", steps.len());
    }

    #[test]
    fn slow_is_a_reading_pace() {
        let seconds = run(Pace::Slow.cruise(), 1300.0).len() as f64 / 60.0;
        assert!((4.5..6.5).contains(&seconds), "{seconds} s for a screen");
    }

    #[test]
    fn wheel_units_keep_the_fractions() {
        let mut wheel = Wheel { pixels_per_unit: 8.8, owed: 0.0 };
        let sent: f64 = (0..600).map(|_| wheel.units(4.33)).sum();
        assert!((sent * 8.8 - 600.0 * 4.33).abs() < 1.2);
    }

    #[test]
    fn never_claims_a_scroll_that_did_not_happen() {
        let down = (0.0, 1.0);
        assert!(describe(Stop::Arrived, Some(500.0), Some(0.0), true, down).contains("nothing moved"));
        assert!(describe(Stop::Arrived, Some(500.0), Some(120.0), true, down).contains("reached the end"));
        assert_eq!(describe(Stop::Arrived, Some(500.0), Some(480.0), true, down), "scrolled down 480 px");
        assert!(describe(Stop::Halted, None, Some(900.0), true, down).contains("900 px"));
        assert!(describe(Stop::Edge, None, Some(900.0), true, (0.0, -1.0)).contains("up 900 px and reached the start"));
    }

    #[test]
    fn what_the_program_did_not_confirm_is_told_only_if_nobody_measured_it() {
        let down = (0.0, 1.0);
        let doubt = format!("scrolled down some way, {NOT_CONFIRMED_AT_ALL}");
        for stop in [Stop::Arrived, Stop::TooLong] {
            assert_eq!(describe(stop, Some(500.0), None, false, down), doubt, "{stop:?}");
        }
        assert_eq!(describe(Stop::Arrived, Some(500.0), Some(480.0), false, down), "scrolled down 480 px");
        assert!(describe(Stop::Arrived, Some(500.0), Some(0.0), false, down).starts_with("nothing moved"));
        assert_eq!(describe(Stop::Arrived, Some(500.0), None, true, down), "scrolled down some way", "a yes is no measure");
        // whoever took it back knows more than the program
        assert!(describe(Stop::Halted, None, None, false, down).contains("the user stopped it"));
        assert_eq!(crate::proof::fate_of_scroll(&doubt), crate::proof::Fate::Ran);
    }
}
