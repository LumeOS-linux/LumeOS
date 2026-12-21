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
    assert_eq!(scenarios.len(), 6);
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
    for s in reference().iter().filter(|s| s.name != "volta no meio") {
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
    let feel = Feel { accel: false, ..Feel::DEFAULT };
    let base = Instant::now();
    let mut g = Glide::default();
    let _ = g.wheel_with(3.0, base, 0.0, 1e5, &feel);
    let mut shown = 0.0;
    for k in 0..4 {
        shown = g.frame(ms(base, 16.667 * f64::from(k)), 1e5).unwrap();
    }
    let _ = g.wheel_with(-1.0, ms(base, 60.0), shown, 1e5, &feel);
    let next = g.frame(ms(base, 66.668), 1e5).unwrap();
    assert!(next <= shown + 1e-3, "jumped on from {shown} to {next}");
    assert!(shown - next < 5.0, "jumped back from {shown} to {next}");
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
    let keep = feel();
    set_feel(Feel { notch: -5.0, duration: 0.0, start_slope: 9.0, accel_max: 0.0, ..Feel::DEFAULT });
    let f = feel();
    assert_eq!((f.notch, f.duration, f.start_slope, f.accel_max), (1.0, 0.016, 3.0, 1.0));
    set_feel(keep);
}
