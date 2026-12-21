use super::*;

fn ms(base: Instant, t: f64) -> Instant {
    base + Duration::from_secs_f64(t / 1000.0)
}

struct Scenario {
    name: String,
    max: f32,
    /// ('E', ms, lines) or ('F', ms, offset the page shows).
    items: Vec<(char, f64, f32)>,
}

/// `reference.txt`: «Suave B» run by the page's own JavaScript
/// (`docs/estudio/referencia.mjs` over `variantes.js`).
fn reference() -> Vec<Scenario> {
    let mut out: Vec<Scenario> = Vec::new();
    for line in include_str!("reference.txt").lines() {
        let mut f = line.splitn(3, ' ');
        match (f.next(), f.next(), f.next()) {
            (Some("S"), Some(max), Some(name)) => out.push(Scenario {
                name: name.to_owned(),
                max: max.parse().unwrap(),
                items: Vec::new(),
            }),
            (Some(k @ ("E" | "F")), Some(t), Some(v)) => out.last_mut().unwrap().items.push((
                k.chars().next().unwrap(),
                t.parse().unwrap(),
                v.parse().unwrap(),
            )),
            _ => {}
        }
    }
    out
}

/// Runs a scenario the way a scrollable does: events move the destination,
/// frames move the content. The offset shown after every frame.
fn run(s: &Scenario, feel: &Feel) -> Vec<(f64, f32, f32)> {
    let base = Instant::now();
    let mut glide = Glide::default();
    let mut off = 0.0;
    let mut shown = Vec::new();
    for &(k, t, v) in &s.items {
        if k == 'E' {
            let _ = glide.wheel_with(v, ms(base, t), off, s.max, feel);
        } else {
            if let Some(p) = glide.frame(ms(base, t), s.max) {
                off = p;
            }
            shown.push((t, off, v));
        }
    }
    shown
}

#[test]
fn it_moves_as_the_page_the_owner_picked() {
    let feel = Feel::DEFAULT;
    let scenarios = reference();
    assert_eq!(scenarios.len(), 9);
    for s in &scenarios {
        for (t, rust, js) in run(s, &feel) {
            assert!(
                (rust - js).abs() <= 0.01,
                "{}: at {t} ms the engine shows {rust}, the page {js}",
                s.name
            );
        }
    }
}

#[test]
fn its_numbers_are_the_pages() {
    // variantes.js, suaveB.p: notch 40, T 200, s0 3, accRef 10, accMax 5, accWin 150.
    let line = include_str!("reference.txt").lines().next().unwrap();
    for key in ["\"notch\":40", "\"T\":200", "\"s0\":3", "\"accOn\":true", "\"accRef\":10", "\"accMax\":5", "\"accWin\":150"] {
        assert!(line.contains(key), "{key} not in {line}");
    }
    let f = Feel::DEFAULT;
    assert_eq!((f.notch, f.duration, f.start_slope), (40.0, 0.2, 3.0));
    assert_eq!((f.accel, f.accel_ref, f.accel_max, f.accel_window), (true, 10.0, 5.0, 0.15));
}

#[test]
fn it_never_passes_where_it_goes_nor_turns_back_on_its_own() {
    for s in reference().iter().filter(|s| s.name != "volta no meio" && !s.name.starts_with("inverte")) {
        let shown = run(s, &Feel::DEFAULT);
        let end = shown.last().unwrap().1;
        for w in shown.windows(2) {
            assert!(w[1].1 >= w[0].1 - 1e-3, "{}: went back at {} ms", s.name, w[1].0);
            assert!(w[1].1 <= end + 1e-3, "{}: past {end} at {} ms", s.name, w[1].0);
        }
    }
}

#[test]
fn a_notch_on_the_way_keeps_the_speed() {
    let feel = Feel { accel: false, ..Feel::DEFAULT };
    let base = Instant::now();
    let mut g = Glide::default();
    assert!(g.wheel_with(1.0, base, 0.0, 1e5, &feel));
    for t in [20.0, 60.0, 120.0, 180.0] {
        let now = ms(base, t);
        let before = g.curve.unwrap().at(now);
        assert!(g.wheel_with(1.0, now, before.0, 1e5, &feel));
        let after = g.curve.unwrap().at(now);
        assert!((after.0 - before.0).abs() < 1e-3, "{t} ms: jumped from {} to {}", before.0, after.0);
        assert!((after.1 - before.1).abs() < 1e-2 * before.1.abs().max(1.0), "{t} ms: speed {} → {}", before.1, after.1);
    }
}

#[test]
fn from_rest_it_starts_at_once_and_ends_at_rest() {
    let feel = Feel { accel: false, ..Feel::DEFAULT };
    let base = Instant::now();
    let mut g = Glide::default();
    let _ = g.wheel_with(1.0, base, 0.0, 1e5, &feel);
    let c = g.curve.unwrap();
    // An ease-out cubic: 3 × 40 px / 0.2 s = 600 px/s at once, no slow start.
    assert!((c.at(base).1 - 600.0).abs() < 1e-2);
    let (p, v, _) = c.at(ms(base, 199.0));
    assert!(v.abs() < 2.0 && (p - 40.0).abs() < 1e-3);
}

#[test]
fn the_first_frame_after_a_notch_already_moves() {
    // Drawn at once after the notch, seen a refresh later: an ease-out cubic
    // at 16.667 of 200 ms is 23 % of the way.
    let feel = Feel { accel: false, ..Feel::DEFAULT };
    let base = Instant::now();
    let mut g = Glide::default();
    let _ = g.wheel_with(1.0, base, 0.0, 1e5, &feel);
    let p = g.frame(ms(base, 0.3), 1e5).unwrap();
    let u = (0.3 + 16.667) / 200.0;
    let want = 40.0 * (1.0 - (1.0 - u) * (1.0 - u) * (1.0 - u));
    assert!((f64::from(p) - want).abs() < 0.05, "{p} vs {want}");
}

#[test]
fn turning_back_starts_where_it_shows() {
    // Three notches on, frames showing it, then two back to behind what
    // shows: it stops where it shows and goes back, never on first, never
    // past where it goes back to, and no bounce.
    let feel = Feel { accel: false, ..Feel::DEFAULT };
    let base = Instant::now();
    let mut g = Glide::default();
    let _ = g.wheel_with(3.0, base, 0.0, 1e5, &feel);
    let mut shown = 0.0;
    for k in 0..4 {
        shown = g.frame(ms(base, 0.5 + 16.667 * f64::from(k)), 1e5).unwrap();
    }
    assert!(shown > 80.0, "{shown}");
    let _ = g.wheel_with(-2.0, ms(base, 52.0), shown, 1e5, &feel);
    assert_eq!(g.curve.unwrap().s, 0.0, "the turn back did not start from a stop");
    assert_eq!(g.curve.unwrap().from, shown);
    let mut last = shown;
    let mut t = 0.5 + 16.667 * 4.0;
    while let Some(p) = g.frame(ms(base, t), 1e5) {
        assert!(p <= last + 1e-3, "went on from {last} to {p} at {t} ms");
        assert!(p >= 40.0 - 1e-3, "past 40 at {t} ms: {p}");
        last = p;
        t += 16.667;
    }
    assert_eq!(last, 40.0);
}

#[test]
fn a_shorter_destination_never_steps_back() {
    // The review's case: five notches, one frame, then 3.5 back (to 60,
    // ahead of what shows): on to 60, never back.
    let feel = Feel { accel: false, ..Feel::DEFAULT };
    let base = Instant::now();
    let mut g = Glide::default();
    let _ = g.wheel_with(5.0, base, 0.0, 1e5, &feel);
    let shown = g.frame(ms(base, 0.5), 1e5).unwrap();
    let _ = g.wheel_with(-3.5, ms(base, 5.0), shown, 1e5, &feel);
    let mut last = shown;
    for t in [6.0, 17.17, 33.8, 50.5, 67.2, 84.0, 100.0, 120.0] {
        let Some(p) = g.frame(ms(base, t), 1e5) else { break };
        assert!(p >= last - 1e-3, "stepped back from {last} to {p} at {t} ms");
        assert!(p <= 60.0 + 1e-3, "past 60 at {t} ms: {p}");
        last = p;
    }
}

#[test]
fn a_shrinking_content_ends_the_glide_and_keeps_the_notches() {
    let feel = Feel { accel: false, ..Feel::DEFAULT };
    let base = Instant::now();
    let mut g = Glide::default();
    let _ = g.wheel_with(10.0, base, 0.0, 1000.0, &feel);
    let mut at = 0.0;
    for k in 0..6 {
        at = g.frame(ms(base, 16.667 * f64::from(k)), 1000.0).unwrap();
    }
    // The content shrinks to 200: the frame stops there, and the glide too.
    assert!(at > 200.0);
    assert_eq!(g.frame(ms(base, 116.7), 200.0), Some(200.0));
    assert!(!g.is_active());
    // A notch up then goes up from 200, not lost in the old 400.
    assert!(g.wheel_with(-1.0, ms(base, 120.0), 200.0, 200.0, &feel));
    assert_eq!(g.destination(), Some(160.0));
    // A curve that ended past the new end: from where it shows, no ghost.
    let mut g = Glide::default();
    let _ = g.wheel_with(10.0, base, 0.0, 1000.0, &feel);
    let _ = g.frame(ms(base, 16.667), 1000.0);
    assert!(g.wheel_with(-1.0, ms(base, 400.0), 200.0, 200.0, &feel));
    assert_eq!(g.curve.unwrap().from, 200.0);
    assert_eq!(g.destination(), Some(160.0));
}

/// The positions a 5-notch glide shows on frames drawn at `times` (ms).
fn glide_on(times: &[f64]) -> Vec<f32> {
    let feel = Feel { accel: false, ..Feel::DEFAULT };
    let base = Instant::now();
    let mut g = Glide::default();
    let _ = g.wheel_with(5.0, base, 0.0, 1e5, &feel);
    let mut out = Vec::new();
    for &t in times {
        match g.frame(ms(base, t), 1e5) {
            Some(p) => out.push(p),
            None => break,
        }
    }
    out
}

/// Never back, from the first frame; and it gets there.
fn never_back(name: &str, ps: &[f32]) {
    for (k, w) in ps.windows(2).enumerate() {
        assert!(w[1] >= w[0], "{name}: frame {} went back from {} to {}", k + 1, w[0], w[1]);
    }
    assert!((ps.last().copied().unwrap_or(0.0) - 200.0).abs() < 1e-3, "{name}: ended at {:?}", ps.last());
}

#[test]
fn a_faster_display_is_not_held_to_60_hz() {
    let every = |dt: f64, n: usize| (0..n).map(|k| 0.5 + dt * k as f64).collect::<Vec<_>>();
    // 120 and 240 Hz, never told: never back, and once it has found the
    // display, every frame moves on.
    for (name, dt) in [("120 Hz", 8.333), ("240 Hz", 1000.0 / 240.0), ("144 Hz", 1000.0 / 144.0)] {
        let ps = glide_on(&every(dt, 120));
        never_back(name, &ps);
        for k in 4..ps.len() {
            if ps[k] < 199.0 {
                assert!(ps[k] > ps[k - 1], "{name}: frame {k} held at {}", ps[k]);
            }
        }
    }
    // 120 Hz with a little jitter, and a frame that comes early.
    let mut times = vec![0.5, 9.5, 18.5, 21.5];
    let jitter = [0.7, -0.7, 0.3, -0.4, 0.0, 0.6];
    for k in 0..60 {
        times.push(21.5 + 8.333 * f64::from(k + 1) + jitter[k as usize % jitter.len()]);
    }
    never_back("120 Hz with jitter", &glide_on(&times));
    // 60 Hz with frames bunched in one refresh (two or three of them).
    let mut times = vec![0.5, 4.5, 8.5];
    for k in 1..30 {
        let t = 0.5 + 16.667 * f64::from(k);
        times.push(t);
        if k % 3 == 0 {
            times.push(t + 4.0);
            times.push(t + 8.0);
        }
    }
    never_back("60 Hz bunched", &glide_on(&times));
}

#[test]
fn a_frame_drawn_twice_at_one_moment_shows_the_same() {
    let base = Instant::now();
    let mut g = FrameGrid::default();
    for k in 0..6 {
        let _ = g.seen(ms(base, 4.167 * f64::from(k)));
    }
    let a = g.seen(ms(base, 25.0));
    assert_eq!(g.seen(ms(base, 25.0)), a);
}

#[test]
fn a_tiny_piece_of_a_notch_still_glides() {
    // A third of a pixel (1/120 of a notch at 40 px): it adds to where it
    // goes and glides, it does not jump.
    let feel = Feel { accel: false, ..Feel::DEFAULT };
    let base = Instant::now();
    let mut g = Glide::default();
    assert!(g.wheel_with(1.0 / 120.0, base, 0.0, 1e5, &feel));
    let c = g.curve.unwrap();
    assert!(c.dur > 0.1, "{}", c.dur);
}

#[test]
fn at_rest_it_asks_for_nothing() {
    let base = Instant::now();
    let mut g = Glide::default();
    assert_eq!(g.frame(base, 1000.0), None);
    let _ = g.wheel_with(1.0, base, 0.0, 1000.0, &Feel::DEFAULT);
    let mut t = 0.0;
    let mut last = None;
    while let Some(p) = g.frame(ms(base, t), 1000.0) {
        last = Some(p);
        t += 16.667;
        assert!(t < 400.0, "still moving after 400 ms");
    }
    assert_eq!(last, Some(40.0));
    assert!(!g.is_active());
    assert_eq!(g.frame(ms(base, t + 16.667), 1000.0), None);
}

#[test]
fn frames_land_on_the_refresh_grid() {
    let feel = Feel { accel: false, ..Feel::DEFAULT };
    let base = Instant::now();
    let mut g = Glide::default();
    let _ = g.wheel_with(1.0, base, 0.0, 1e5, &feel);
    let a = g.frame(ms(base, 16.667), 1e5).unwrap();
    // Drawn again 5 ms later, still that refresh: the same position.
    let b = g.frame(ms(base, 21.667), 1e5).unwrap();
    assert_eq!(a, b);
    // A frame 30 ms late moves on by two refreshes, as if none was missed.
    let mut h = Glide::default();
    let _ = h.wheel_with(1.0, base, 0.0, 1e5, &feel);
    let _ = h.frame(ms(base, 16.667), 1e5);
    let _ = h.frame(ms(base, 33.334), 1e5);
    let on_time = h.frame(ms(base, 66.668), 1e5).unwrap();
    let late = g.frame(ms(base, 64.9), 1e5).unwrap();
    assert!((late - on_time).abs() < 1e-3, "{late} vs {on_time}");
}

#[test]
fn two_frames_in_one_refresh_stand_for_it_once() {
    let base = Instant::now();
    let near = |a: Instant, b: Instant| a.max(b).duration_since(a.min(b)) < Duration::from_micros(1);
    let mut g = FrameGrid::default();
    let t0 = g.at(base);
    // Drawn 9 ms later (it rounds up to the next refresh): it is.
    let t1 = g.at(ms(base, 9.0));
    assert!(near(t1, ms(base, 16.667)));
    // 5 ms after that, the same refresh: the same moment, not one more.
    assert_eq!(g.at(ms(base, 14.0)), t1);
    // Then late: as many refreshes as it was late, from the anchor.
    assert!(near(g.at(ms(base, 43.0)), ms(base, 50.001)));
    assert!(t0 < t1);
}

#[test]
fn quick_notches_go_further_slow_ones_do_not() {
    let feel = Feel::DEFAULT;
    let base = Instant::now();
    let mut a = Accel::default();
    for k in 0..5 {
        assert_eq!(a.mult(1.0, ms(base, 220.0 * f64::from(k)), &feel), 1.0);
    }
    // The owner's quick turn: ~50 notches a second, in pieces 10 ms apart.
    let mut a = Accel::default();
    let mut m = 1.0;
    for k in 0..12 {
        m = a.mult(0.5, ms(base, 10.0 * f64::from(k)), &feel);
    }
    assert!((m - 5.0).abs() < 1e-3, "{m}");
    // Turning the other way starts over.
    assert_eq!(a.mult(-0.5, ms(base, 125.0), &feel), 1.0);
    // Off: always 1.
    let off = Feel { accel: false, ..feel };
    assert_eq!(Accel::default().mult(0.5, base, &off), 1.0);
}

#[test]
fn it_stops_at_the_ends() {
    let base = Instant::now();
    let mut g = Glide::default();
    for k in 0..30 {
        let _ = g.wheel_with(1.0, ms(base, 10.0 * f64::from(k)), 0.0, 120.0, &Feel::DEFAULT);
    }
    assert_eq!(g.destination(), Some(120.0));
    let mut g = Glide::default();
    assert!(!g.wheel_with(-1.0, base, 0.0, 120.0, &Feel::DEFAULT));
}

#[test]
fn feel_out_of_range_is_brought_back() {
    // Without touching the suite's own (tests run side by side).
    let f = Feel { notch: -5.0, duration: 0.0, start_slope: 9.0, accel_max: 0.0, accel_ref: f32::NAN, ..Feel::DEFAULT }
        .clamped();
    assert_eq!((f.notch, f.duration, f.start_slope, f.accel_max), (1.0, 0.016, 3.0, 1.0));
    assert_eq!(f.accel_ref, Feel::DEFAULT.accel_ref);
    assert_eq!(Feel { duration: f32::INFINITY, ..Feel::DEFAULT }.clamped().duration, Feel::DEFAULT.duration);
}


#[test]
fn frames_on_the_beat_after_one_off_it_move_one_refresh_each() {
    // The dummy (21/12): the first frame drawn at the wheel event, the
    // display's beat 8.4 ms after it, with a millisecond of jitter. Counted
    // from the first frame, the beat sat on the rounding edge: one frame
    // held, the next doubled. Counted from the beat, every frame after the
    // second moves on one refresh.
    let base = Instant::now();
    let p = period().as_secs_f64() * 1000.0;
    let jitter = [0.9, -0.9, 0.5, -1.0, 0.2, 1.0, -0.6, 0.0, -0.3, 0.8];
    for off in [8.1, 8.44, 8.7, 3.0, 13.0] {
        let mut g = FrameGrid::default();
        let mut times = vec![0.3, off];
        for k in 1..40 {
            times.push(off + p * f64::from(k) + jitter[k as usize % jitter.len()]);
        }
        let ts: Vec<Instant> = times.iter().map(|&t| g.at(ms(base, t))).collect();
        for k in 3..ts.len() {
            let step = ts[k].duration_since(ts[k - 1]).as_secs_f64() * 1000.0;
            assert!((step - p).abs() < 1e-3, "off {off}: frame {k} stepped {step} ms");
        }
    }
}
