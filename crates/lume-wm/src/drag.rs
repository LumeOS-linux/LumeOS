// SPDX-License-Identifier: GPL-3.0-or-later
//! One drag with the left button: press, a way of small moves, release, all under one lease. Nothing stays down: `lume-comp` lets go
//! of what a connection holds as soon as it closes, and unless the release was confirmed [`Held`] closes it. That is so after an
//! error and a stop, when nobody waits for the drag any more, and past [`MOST`], which a thread of its own watches: it closes the
//! connection also when the rest of the process hangs.

use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::lume_comp::InputRefused;
use crate::{DiveInputOp, DiveLeaseClient, DiveMouseButton};

/// What is held from right after the press until after the release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Takes a copy along, in most programs that draw.
    Alt,
    /// Keeps the shape, or the direction.
    Shift,
}

impl Hold {
    const fn key(self) -> &'static str {
        match self {
            Self::Alt => "alt",
            Self::Shift => "shift",
        }
    }
}

/// Why a drag did not go all the way. The button is up, and what moved until then stays where it is.
#[derive(Debug)]
pub enum Broke {
    /// The points are so close to each other that it would be a click. Nothing was pressed.
    Nowhere,
    /// Turned down before the press: at most the pointer moved. Without the word of `lume-comp` for that it is [`Self::Failed`].
    NotBegun(io::Error),
    Stopped,
    /// It took longer than [`MOST`].
    TooLong,
    Failed(io::Error),
}

/// The button is down for no longer than this. A drag takes less than two seconds.
pub const MOST: Duration = if cfg!(test) { Duration::from_millis(1200) } else { Duration::from_secs(6) };
/// How a drag spends its time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    /// The program gets this long to see the press before anything moves.
    pub before: Duration,
    /// And this long to see the last place before the release.
    pub after: Duration,
    /// From one batch of moves to the next.
    pub every: Duration,
    /// On a corner. A program that takes one place for each frame would cut it, by up to 15 pixels.
    pub rests: Duration,
    /// Between two moves, in pixels, unless that would take more of them than [`MOST_MOVES`]. Infinite: only the points themselves.
    pub stride: f64,
}

impl Pace {
    /// For any program: about a frame of 60 Hz from one batch to the next, and longer than one on a corner.
    pub const SURE: Self = Self {
        before: Duration::from_millis(if cfg!(test) { 1 } else { 40 }),
        after: Duration::from_millis(if cfg!(test) { 1 } else { 40 }),
        every: Duration::from_millis(if cfg!(test) { 1 } else { 12 }),
        rests: Duration::from_millis(if cfg!(test) { 1 } else { 20 }),
        stride: 16.0,
    };

    /// By words like `before=17 after=0 every=12 rests=20 stride=0`, for whoever measures it: what is not said is as in [`Self::SURE`], a
    /// time is of at most 200 ms, and a stride of nothing is an infinite one.
    pub fn read(words: &str) -> Self {
        let mut pace = Self::SURE;
        for (name, value) in words.split_whitespace().filter_map(|word| word.split_once('=')) {
            let Ok(value) = value.parse::<u16>() else { continue };
            let time = Duration::from_millis(u64::from(value.min(200)));
            match name {
                "before" => pace.before = time,
                "after" => pace.after = time,
                "every" => pace.every = time,
                "rests" => pace.rests = time,
                "stride" => pace.stride = if value == 0 { f64::INFINITY } else { f64::from(value) },
                _ => {}
            }
        }
        pace
    }
}

const MOST_MOVES: f64 = 240.0;
/// Moves in one batch.
const TOGETHER: usize = 2;
/// A turn sharper than this, in degrees, is a corner. The points of a curve turn less, as there are many of them. Without a rest a
/// ring of twelve points, which turns 30 degrees at each, was cut by up to 8 pixels in Excalidraw.
const CORNER: f64 = 20.0;
/// More corners than this get no rest: a drag has to end before [`MOST`].
const MOST_RESTS: usize = 80;
/// Points closer than this are a click for every program.
const APART: f64 = 6.0;

/// Drags in `window` through `points`, which are of the whole screen as `lume-comp` counts it, until `stop` is ready. The lease comes
/// back only when the button is known to be up. Otherwise it is gone, and the next step takes another.
///
/// What [`DiveLeaseClient::only_after`] says is for the press alone. `lume-comp` lets go of what it turns down, and on the way that would leave what is
/// dragged over whatever is there.
pub async fn drag(lease: DiveLeaseClient, window: &str, points: &[(f64, f64)], hold: Option<Hold>, pace: Pace, stop: impl Future<Output = ()>) -> Result<DiveLeaseClient, Broke> {
    goes(lease, window, points, hold, pace, false, stop).await
}

/// The same for a line of a drawing, which may end anywhere: what `only_after` says is for all of it.
pub async fn stroke(lease: DiveLeaseClient, window: &str, points: &[(f64, f64)], hold: Option<Hold>, pace: Pace, stop: impl Future<Output = ()>) -> Result<DiveLeaseClient, Broke> {
    goes(lease, window, points, hold, pace, true, stop).await
}

async fn goes(
    mut lease: DiveLeaseClient,
    window: &str,
    points: &[(f64, f64)],
    hold: Option<Hold>,
    pace: Pace,
    may_end_anywhere: bool,
    stop: impl Future<Output = ()>,
) -> Result<DiveLeaseClient, Broke> {
    let parts = along(points, hold, pace.stride).ok_or(Broke::Nowhere)?;
    // Before the press: without someone who watches it nothing goes down.
    let held = Held::watch(&lease).map_err(Broke::Failed)?;
    let last = parts.len() - 1;
    let hand = lease.meant();
    let all = async {
        let mut rests = false;
        for (at, (part, corner)) in parts.into_iter().enumerate() {
            if at > 0 {
                tokio::time::sleep(if at == last { pace.after } else if at == 1 { pace.before } else if rests { pace.rests } else { pace.every }).await;
            }
            rests = corner;
            lease.only_after(hand.filter(|_| at == 0 || may_end_anywhere));
            lease.send_input_to(part, window).await.map_err(|err| {
                let only_moved = at == 0 && InputRefused::of(&err).is_some_and(|refused| refused.counted && refused.ops_done <= 1);
                if only_moved { Broke::NotBegun(err) } else { Broke::Failed(err) }
            })?;
        }
        Ok(())
    };
    let went = tokio::select! {
        biased;
        () = stop => Err(Broke::Stopped),
        went = all => went,
    };
    let in_time = held.ends(went.is_ok());
    match went {
        Ok(()) if in_time => Ok(lease),
        Err(Broke::Stopped) => Err(Broke::Stopped),
        Err(why) if in_time => Err(why),
        _ => Err(Broke::TooLong),
    }
}

/// Whether the way turns sharply at the point `at` of it.
fn is_corner(points: &[(f64, f64)], at: usize) -> bool {
    let here = points[at];
    let apart = |other: &&(f64, f64)| (other.0 - here.0).hypot(other.1 - here.1) >= 1.0;
    let (Some(from), Some(to)) = (points[..at].iter().rev().find(apart), points[at + 1..].iter().find(apart)) else { return false };
    let turn = ((to.1 - here.1).atan2(to.0 - here.0) - (here.1 - from.1).atan2(here.0 - from.0)).to_degrees().rem_euclid(360.0);
    turn.min(360.0 - turn) > CORNER
}

/// One batch, and whether it ends on a corner.
type Part = (Vec<DiveInputOp>, bool);

/// The batches of a drag: the press, the way and the release. `None` when it goes nowhere.
fn along(points: &[(f64, f64)], hold: Option<Hold>, stride: f64) -> Option<Vec<Part>> {
    let far = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1);
    let &start = points.first()?;
    // "NaN" and "inf" are no place either.
    if points.iter().any(|at| !at.0.is_finite() || !at.1.is_finite()) || !points.iter().any(|at| far(start, *at) >= APART) {
        return None;
    }
    let long: f64 = points.windows(2).map(|two| far(two[0], two[1])).sum();
    let stride = stride.max(long / MOST_MOVES);
    let go = |(x, y): (f64, f64)| DiveInputOp::PointerMoveAbs { x, y };
    let button = |pressed| DiveInputOp::PointerButton { button: DiveMouseButton::Left, pressed };
    let key = |pressed| hold.map(|hold| DiveInputOp::KeySym { keysym: hold.key().into(), pressed });
    let mut way: Vec<Part> = Vec::new();
    // What came since the last corner. A batch ends on each of them, so that nothing goes past one before the rest.
    let (mut since, mut rests) = (Vec::new(), 0);
    for (i, two) in points.windows(2).enumerate() {
        let steps = (far(two[0], two[1]) / stride).ceil().max(1.0) as u32;
        since.extend((1..=steps).map(|i| {
            let part = f64::from(i) / f64::from(steps);
            // The corner itself, whatever the sum of its parts comes to.
            go(if i == steps { two[1] } else { (two[0].0 + (two[1].0 - two[0].0) * part, two[0].1 + (two[1].1 - two[0].1) * part) })
        }));
        let corner = rests < MOST_RESTS && is_corner(points, i + 1);
        if corner || i + 2 == points.len() {
            rests += usize::from(corner);
            way.extend(since.chunks(TOGETHER).map(|ops| (ops.to_vec(), false)));
            since.clear();
            if let Some(last) = way.last_mut() {
                last.1 = corner;
            }
        }
    }
    let press = [go(start), button(true)].into_iter().chain(key(true)).collect();
    let release = [button(false)].into_iter().chain(key(false)).collect();
    Some(std::iter::once((press, false)).chain(way).chain([(release, false)]).collect())
}

/// Closes the connection of a lease when it is dropped, or when [`MOST`] is over, unless what it holds is up.
struct Held {
    line: UnixStream,
    is_up: bool,
    /// Gone, it ends the thread.
    going: Option<Sender<()>>,
    /// Whether it had to close the connection.
    watches: Option<JoinHandle<bool>>,
}

impl Held {
    fn watch(lease: &DiveLeaseClient) -> io::Result<Self> {
        let line = lease.line()?;
        let cuts = line.try_clone()?;
        let (going, gone) = channel::<()>();
        let watches = std::thread::Builder::new().name("lume-drag".into()).spawn(move || {
            let late = gone.recv_timeout(MOST) == Err(RecvTimeoutError::Timeout);
            if late {
                let _ = cuts.shutdown(Shutdown::Both);
            }
            late
        })?;
        Ok(Self { line, is_up: false, going: Some(going), watches: Some(watches) })
    }

    /// Whether it ended in time. When it did not, the connection is closed whatever `is_up` says.
    fn ends(mut self, is_up: bool) -> bool {
        self.is_up = is_up;
        drop(self.going.take());
        self.watches.take().is_some_and(|watches| watches.join().is_ok_and(|late| !late))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if !self.is_up {
            // Not left to the lease: this end of the connection is open twice.
            let _ = self.line.shutdown(Shutdown::Both);
        }
    }
}

/// Watches over what stays down from one batch to the next, from a thread of its own: unless it is told in time that all goes well it
/// closes the connection, and lume-comp lets go. So it does also when the rest of the process hangs, and as soon as it is dropped.
pub struct Leash {
    line: UnixStream,
    tugs: Option<Sender<()>>,
}

impl Leash {
    pub fn on(lease: &DiveLeaseClient, within: Duration) -> io::Result<Self> {
        let line = lease.line()?;
        let cuts = line.try_clone()?;
        let (tugs, told) = channel::<()>();
        std::thread::Builder::new().name("lume-leash".into()).spawn(move || {
            loop {
                match told.recv_timeout(within) {
                    Ok(()) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => {
                        let _ = cuts.shutdown(Shutdown::Both);
                        return;
                    }
                }
            }
        })?;
        Ok(Self { line, tugs: Some(tugs) })
    }

    /// What tells it that all goes well.
    pub fn tugs(&self) -> Option<Sender<()>> {
        self.tugs.clone()
    }

    /// Nothing is down any more: the connection stays open.
    pub fn off(mut self) {
        self.tugs = None;
    }
}

impl Drop for Leash {
    fn drop(&mut self) {
        if self.tugs.take().is_some() {
            // Not left to the lease: this end of the connection is open more than once.
            let _ = self.line.shutdown(Shutdown::Both);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use serde_json::{Value, json};

    use super::*;
    use crate::DiveMode;

    const WAY: [(f64, f64); 3] = [(100.0, 100.0), (300.0, 100.0), (300.0, 250.0)];

    /// What the compositor does once the drag is on its way.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Does {
        Answers,
        Refuses,
        /// The first batch is turned down, after so many of its operations.
        RefusesFirst(u64),
        Hangs,
        /// Each answer takes this long.
        Slow(u64),
    }

    #[derive(Default)]
    struct Comp {
        held: Vec<String>,
        /// How often something went down, how often a connection closed with it down, and the last place.
        presses: usize,
        cut: usize,
        at: (f64, f64),
        moves: usize,
    }

    /// A compositor that lets go only when it is told to, or when the connection closes. The real one does so when it
    /// refuses a batch as well, and nothing here leans on that.
    fn comp(name: &str, does: Does) -> (PathBuf, Arc<Mutex<Comp>>) {
        let path = std::env::temp_dir().join(format!("lume-drag-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let state = Arc::new(Mutex::new(Comp::default()));
        let seen = Arc::clone(&state);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (stream, seen) = (stream.unwrap(), Arc::clone(&seen));
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    for line in BufReader::new(stream).lines().map_while(Result::ok) {
                        let Some(answer) = answer(&seen, does, &serde_json::from_str(&line).unwrap()) else { continue };
                        if out.write_all(format!("{answer}\n").as_bytes()).is_err() {
                            break;
                        }
                    }
                    let mut seen = seen.lock().unwrap();
                    seen.cut += usize::from(!seen.held.is_empty());
                    seen.held.clear();
                });
            }
        });
        (path, state)
    }

    fn answer(seen: &Mutex<Comp>, does: Does, req: &Value) -> Option<Value> {
        if req["op"] == "dive_acquire" {
            return Some(json!({ "ok": true, "lease_id": 1, "features": crate::lume_comp::NEEDED }));
        }
        if let Does::Slow(ms) = does {
            std::thread::sleep(Duration::from_millis(ms));
        }
        if let Does::RefusesFirst(done) = does {
            return Some(json!({ "ok": false, "error": "refused: elsewhere", "reason": "pointer_elsewhere", "ops_done": done, "typed": 0 }));
        }
        let mut seen = seen.lock().unwrap();
        if seen.moves > 6 {
            match does {
                Does::Refuses => return Some(json!({ "ok": false, "error": "refused: not now", "ops_done": 0, "typed": 0 })),
                Does::Hangs => return None,
                _ => {}
            }
        }
        assert_eq!((req["target_window_id"].as_str(), req["target_pinned"].as_bool()), (Some("7"), Some(true)));
        for op in req["ops"].as_array().unwrap() {
            if op["type"] == "pointer_move_abs" {
                seen.at = (op["x"].as_f64().unwrap(), op["y"].as_f64().unwrap());
                seen.moves += 1;
                continue;
            }
            let what = op["button"].as_str().or(op["keysym"].as_str()).unwrap().to_string();
            if op["pressed"] == true {
                seen.held.push(what);
                seen.presses += 1;
            } else {
                assert!(seen.held.contains(&what), "{what} was not down");
                seen.held.retain(|held| *held != what);
            }
        }
        Some(json!({ "ok": true, "ops_done": req["ops"].as_array().unwrap().len(), "typed": 0 }))
    }

    async fn lease(path: &Path) -> DiveLeaseClient {
        DiveLeaseClient::acquire_at(path, DiveMode::Act, "test").await.unwrap()
    }

    /// Until the button and the key are down and the pointer moves.
    async fn on_its_way(state: &Mutex<Comp>) {
        while { let seen = state.lock().unwrap(); seen.held.len() < 2 || seen.moves < 4 } {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// The button and the key came up because the connection closed.
    fn lets_go(state: &Mutex<Comp>, within: Duration) {
        let by = Instant::now() + within;
        loop {
            let seen = state.lock().unwrap();
            if seen.cut == 1 && seen.held.is_empty() {
                assert_eq!(seen.presses, 2, "it is not begun again");
                return;
            }
            assert!(Instant::now() < by, "still down: {:?}", seen.held);
            drop(seen);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    const SOON: Duration = Duration::from_millis(400);

    #[tokio::test]
    async fn a_drag_goes_all_the_way_and_its_lease_is_good_for_another() {
        let (path, state) = comp("whole", Does::Answers);
        let mut lease = lease(&path).await;
        for (i, hold) in [None, Some(Hold::Alt), Some(Hold::Shift)].into_iter().enumerate() {
            lease = drag(lease, "7", &WAY, hold, Pace::SURE, std::future::pending()).await.unwrap();
            let seen = state.lock().unwrap();
            assert_eq!((seen.held.len(), seen.at, seen.presses, seen.cut), (0, WAY[2], [1, 3, 5][i], 0));
        }
        // Past the time of the last one: nobody watches a drag that is over.
        tokio::time::sleep(MOST + Duration::from_millis(200)).await;
        assert!(drag(lease, "7", &WAY, None, Pace::SURE, std::future::pending()).await.is_ok());
    }

    #[tokio::test]
    async fn what_stays_down_is_let_go_when_nobody_says_that_all_goes_well() {
        const WITHIN: Duration = Duration::from_millis(300);
        let press = || vec![DiveInputOp::PointerMoveAbs { x: 9.0, y: 9.0 }, DiveInputOp::PointerButton { button: DiveMouseButton::Left, pressed: true }];
        for (name, dropped) in [("leash-late", false), ("leash-dropped", true)] {
            let (path, state) = comp(name, Does::Answers);
            let mut lease = lease(&path).await;
            let leash = Leash::on(&lease, WITHIN).unwrap();
            lease.send_input_to(press(), "7").await.unwrap();
            for _ in 0..4 {
                std::thread::sleep(WITHIN / 2);
                leash.tugs().unwrap().send(()).unwrap();
            }
            assert_eq!(state.lock().unwrap().held.len(), 1, "{name}: it was told");
            // Nothing of tokio runs here from now on: the thread does it alone.
            if dropped {
                drop(leash);
                std::thread::sleep(WITHIN / 3);
            } else {
                std::thread::sleep(WITHIN * 3);
            }
            let seen = state.lock().unwrap();
            assert_eq!((seen.held.len(), seen.cut), (0, 1), "{name}");
        }
        // told that nothing is down, it leaves the connection as it is
        let (path, _state) = comp("leash-off", Does::Answers);
        let mut lease = lease(&path).await;
        Leash::on(&lease, WITHIN).unwrap().off();
        std::thread::sleep(WITHIN * 2);
        assert!(lease.send_input_to(vec![DiveInputOp::PointerMoveAbs { x: 9.0, y: 9.0 }], "7").await.is_ok());
    }

    #[tokio::test]
    async fn a_stop_lets_go() {
        let (path, state) = comp("stop", Does::Answers);
        let ended = drag(lease(&path).await, "7", &WAY, Some(Hold::Alt), Pace::SURE, on_its_way(&state)).await;
        assert!(matches!(ended, Err(Broke::Stopped)));
        lets_go(&state, SOON);
    }

    #[tokio::test]
    async fn a_stop_from_before_presses_nothing() {
        let (path, state) = comp("before", Does::Answers);
        assert!(matches!(drag(lease(&path).await, "7", &WAY, None, Pace::SURE, async {}).await, Err(Broke::Stopped)));
        assert_eq!(state.lock().unwrap().presses, 0);
    }

    #[tokio::test]
    async fn it_has_not_begun_only_when_nothing_was_pressed() {
        for (name, done, not_begun) in [("first-0", 0, true), ("first-1", 1, true), ("first-2", 2, false)] {
            let (path, _) = comp(name, Does::RefusesFirst(done));
            let ended = drag(lease(&path).await, "7", &WAY, Some(Hold::Alt), Pace::SURE, std::future::pending()).await.err();
            assert_eq!(matches!(ended, Some(Broke::NotBegun(_))), not_begun, "{name}: {ended:?}");
            assert_eq!(matches!(ended, Some(Broke::Failed(_))), !not_begun, "{name}");
        }
    }

    #[tokio::test]
    async fn an_error_lets_go() {
        let (path, state) = comp("error", Does::Refuses);
        let ended = drag(lease(&path).await, "7", &WAY, Some(Hold::Alt), Pace::SURE, std::future::pending()).await;
        assert!(matches!(ended, Err(Broke::Failed(_))));
        lets_go(&state, SOON);
    }

    #[tokio::test]
    async fn the_end_of_its_time_lets_go() {
        for (name, does) in [("slow", Does::Slow(200)), ("mute", Does::Hangs)] {
            let (path, state) = comp(name, does);
            let (lease, began) = (lease(&path).await, Instant::now());
            let ended = drag(lease, "7", &WAY, Some(Hold::Alt), Pace::SURE, std::future::pending()).await.map(|_| ());
            assert!(matches!(ended, Err(Broke::TooLong)), "{name}: {ended:?}");
            assert!(began.elapsed() < MOST + SOON, "{name}");
            lets_go(&state, SOON);
        }
    }

    #[tokio::test]
    async fn a_drag_that_nobody_waits_for_lets_go() {
        let (path, state) = comp("dropped", Does::Answers);
        let lease = lease(&path).await;
        tokio::select! {
            ended = drag(lease, "7", &WAY, Some(Hold::Alt), Pace::SURE, std::future::pending()) => panic!("it was over before: {:?}", ended.map(|_| ())),
            () = on_its_way(&state) => {}
        }
        lets_go(&state, SOON);
    }

    /// The only thread of the runtime stands still in the middle of a drag, as in a deadlock.
    #[test]
    fn a_process_that_hangs_lets_go() {
        let (path, state) = comp("hangs", Does::Answers);
        let there = Arc::clone(&state);
        let (wakes, sleeps) = channel::<()>();
        let hung = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async {
                let stands_still = async {
                    on_its_way(&there).await;
                    let _ = sleeps.recv();
                };
                let _ = drag(lease(&path).await, "7", &WAY, Some(Hold::Alt), Pace::SURE, stands_still).await;
            });
        });
        lets_go(&state, MOST * 3);
        assert!(!hung.is_finished(), "it did hang");
        drop(wakes);
        hung.join().unwrap();
    }

    const DIES: &str = "LUME_DRAG_THAT_DIES";

    /// Alone it does nothing: `a_process_that_dies_lets_go` starts it, and kills it.
    #[tokio::test]
    async fn drags_until_it_is_killed() {
        let Some(path) = std::env::var_os(DIES) else { return };
        let _ = drag(lease(Path::new(&path)).await, "7", &[(0.0, 0.0), (3000.0, 0.0)], Some(Hold::Alt), Pace::SURE, std::future::pending()).await;
    }

    #[tokio::test]
    async fn a_process_that_dies_lets_go() {
        let (path, state) = comp("dies", Does::Slow(20));
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "drag::tests::drags_until_it_is_killed"])
            .env(DIES, &path)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let began = tokio::time::timeout(Duration::from_secs(10), on_its_way(&state)).await;
        child.kill().unwrap();
        child.wait().unwrap();
        began.expect("it drags");
        lets_go(&state, SOON);
    }

    #[test]
    fn a_pace_is_read_from_words_and_goes_only_through_the_points() {
        assert_eq!(Pace::read(""), Pace::SURE);
        let pace = Pace::read("before=17 after=0 every=x rests=9000 stride=0 other=3 nothing");
        assert_eq!(pace, Pace { before: Duration::from_millis(17), after: Duration::ZERO, every: Pace::SURE.every, rests: Duration::from_millis(200), stride: f64::INFINITY });
        let parts = along(&WAY, None, pace.stride).unwrap();
        // the press, one batch up to the corner, one to the end, and the release
        assert_eq!(parts.iter().map(|(ops, _)| ops.len()).collect::<Vec<_>>(), [2, 1, 1, 1]);
        assert!(parts[1].1 && !parts[2].1);
    }

    #[test]
    fn it_rests_on_the_corners_and_not_along_a_curve() {
        let rests = |points: &[(f64, f64)]| -> Vec<(f64, f64)> {
            let parts = along(points, None, Pace::SURE.stride).unwrap();
            parts.iter().filter(|(_, corner)| *corner).map(|(ops, _)| if let Some(DiveInputOp::PointerMoveAbs { x, y }) = ops.last() { (*x, *y) } else { panic!("{ops:?}") }).collect()
        };
        assert_eq!(rests(&WAY), [WAY[1]], "neither the start nor the end");
        // the head of an arrow, with a point that is there twice
        assert_eq!(rests(&[(80.0, 185.0), (100.0, 200.0), (100.0, 200.0), (80.0, 215.0)])[0], (100.0, 200.0));
        assert_eq!(rests(&[(0.0, 0.0), (100.0, 0.0), (0.0, 0.0)]), [(100.0, 0.0)], "round and back");
        let circle: Vec<(f64, f64)> = (0..=24).map(|i| f64::from(i) * std::f64::consts::TAU / 24.0).map(|a| (300.0 + 90.0 * a.cos(), 300.0 + 90.0 * a.sin())).collect();
        assert!(rests(&circle).is_empty() && rests(&[(0.0, 0.0), (500.0, 0.0)]).is_empty());
        let ring: Vec<(f64, f64)> = (0..=12).map(|i| f64::from(i) * std::f64::consts::TAU / 12.0).map(|a| (300.0 + 90.0 * a.cos(), 300.0 + 90.0 * a.sin())).collect();
        assert_eq!(rests(&ring).len(), 11);
        // so many that it would never end
        let teeth: Vec<(f64, f64)> = (0..230).map(|i| (f64::from(i) * 5.0, if i % 2 == 0 { 0.0 } else { 14.0 })).collect();
        let took = along(&teeth, None, Pace::SURE.stride).unwrap().iter().map(|(_, corner)| if *corner { 20 } else { 12 }).sum::<u64>();
        assert!(rests(&teeth).len() == MOST_RESTS && took < 5000, "{took} ms");
    }

    #[test]
    fn the_way_has_no_leaps_and_what_goes_nowhere_is_none() {
        let points: Vec<(f64, f64)> = along(&WAY, None, Pace::SURE.stride).unwrap().iter().flat_map(|(ops, _)| ops).filter_map(|op| if let DiveInputOp::PointerMoveAbs { x, y } = op { Some((*x, *y)) } else { None }).collect();
        assert!(points.windows(2).all(|two| (two[0].0 - two[1].0).hypot(two[0].1 - two[1].1) <= Pace::SURE.stride + 0.01), "{points:?}");
        assert!(points.contains(&WAY[1]), "the corner is on the way");
        assert!(along(&[(0.0, 0.0), (9000.0, 0.0)], None, Pace::SURE.stride).unwrap().len() < 130, "a long way takes no more moves");
        assert!(along(&[WAY[0], WAY[1], WAY[0]], None, Pace::SURE.stride).is_some(), "round and back");
        for nowhere in [&[][..], &[WAY[0]], &[WAY[0], (102.0, 101.0)], &[WAY[0], (f64::NAN, 1.0)], &[WAY[0], (f64::INFINITY, 1.0)]] {
            assert!(along(nowhere, None, Pace::SURE.stride).is_none(), "{nowhere:?}");
        }
    }
}
