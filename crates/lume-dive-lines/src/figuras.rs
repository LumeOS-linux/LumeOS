// SPDX-License-Identifier: GPL-3.0-or-later
//! The catalogue of an illustrated drawing: from a name, a box and a colour to the few shapes that make it recognised. It knows nothing
//! of any app or of the screen. The figures themselves are in `figuras.txt`, which tells how they are written.

use crate::scene::{Color, Hue, Paint, Point, Rect, Shape};
use std::sync::LazyLock;

/// The most points of a shape: with the first one again, to close it, there are 80.
pub const MOST: usize = 79;
/// How far a figure that has a form of its own may still be stretched to fill its box.
const STRETCH: f64 = 1.25;
/// What is smaller than this in the units of the scene would be a dot, or a click instead of a stroke: a small figure goes without it.
const DOT: f64 = 12.0;
/// How much a curve turns from one point to the next, in degrees. The hands rest on what turns more than 20, and each point costs time.
const TURN: f64 = 17.0;
/// And how far a curve may be from the straight way between two of its points, in hundredths of the larger side of the figure. A long
/// curve that hardly turns would show its corners otherwise.
const OFF: f64 = 0.2;
/// How much the side of a puff turns, in degrees.
const PUFF: f64 = 130.0;

struct Figure {
    names: Vec<&'static str>,
    ratio: f64,
    stretches: bool,
    other: Color,
    /// A line of the file for each shape. How many points a curve needs depends on the box.
    shapes: Vec<&'static str>,
}

/// One shape, in hundredths of the box.
struct Drawn {
    kind: Kind,
    fill: Tone,
    line: Option<Tone>,
}

enum Kind {
    Oval([f64; 4]),
    Closed(Vec<Point>),
    Open { points: Vec<Point>, smooth: bool },
}

#[derive(Clone, Copy)]
enum Tone {
    Own(Color),
    /// The first or the second colour of the figure, so many shades darker.
    Of { second: bool, darker: i8 },
}

static FIGURES: LazyLock<Vec<Figure>> = LazyLock::new(|| read(include_str!("figuras.txt")).expect("figuras.txt"));
static NAMES: LazyLock<Vec<&'static str>> = LazyLock::new(|| FIGURES.iter().map(|figure| figure.names[0]).collect());

/// The names to tell a model: one word each, in Portuguese without accents. [`figure`] knows others for the same things too.
pub fn names() -> &'static [&'static str] {
    &NAMES
}

/// The shapes of the figure called `name`, from behind to the front, standing on the bottom of `at`. `None` for a name that is none here.
/// Details that are too small are left out, but never the largest shape: at least one comes, and whoever draws tells if it is too small.
pub fn figure(name: &str, at: Rect, color: Color, other: Option<Color>) -> Option<Vec<Shape>> {
    let figure = find(name)?;
    let mut at = at;
    if !figure.stretches {
        let (w, h) = (at.w.min(at.h * figure.ratio * STRETCH), at.h.min(at.w / figure.ratio * STRETCH));
        at = Rect { x: at.x + (at.w - w) / 2.0, y: at.y + at.h - h, w, h };
    }
    let place = |(x, y): Point| (at.x + x * at.w / 100.0, at.y + y * at.h / 100.0);
    let tone = |tone: Tone| match tone {
        Tone::Own(color) => color,
        Tone::Of { second: false, darker } => shaded(color, darker),
        Tone::Of { second: true, darker } => shaded(other.unwrap_or(figure.other), darker),
    };
    let shapes = figure.shapes.iter().filter_map(|line| shape(line, figure.ratio, at.w / at.h)).map(|drawn| {
        let fill = tone(drawn.fill);
        let line = drawn.line.map_or(if is_pale(fill) { Color::new(Hue::Gray, 5) } else { fill }, tone);
        let paint = Paint { fill, line };
        let placed = |points: &[Point]| points.iter().map(|&point| place(point)).collect::<Vec<_>>();
        match &drawn.kind {
            Kind::Oval([x, y, w, h]) => {
                let (x, y) = place((*x, *y));
                let (w, h) = (w * at.w / 100.0, h * at.h / 100.0);
                (w.max(h), Shape::Ellipse { at: Rect { x, y, w, h }, paint })
            }
            Kind::Closed(points) => {
                let points = placed(points);
                (extent(&points), Shape::Polygon { points, paint })
            }
            Kind::Open { points, smooth } => {
                let points = placed(points);
                (extent(&points), Shape::Line { points, color: fill, smooth: *smooth })
            }
        }
    });
    let shapes: Vec<(f64, Shape)> = shapes.collect();
    let least = shapes.iter().map(|shape| shape.0).fold(0.0, f64::max).min(DOT);
    Some(shapes.into_iter().filter(|shape| shape.0 >= least).map(|shape| shape.1).collect())
}

/// How far the points go, across or down.
fn extent(points: &[Point]) -> f64 {
    let far = |of: fn(&Point) -> f64| points.iter().map(of).fold(f64::MIN, f64::max) - points.iter().map(of).fold(f64::MAX, f64::min);
    far(|point| point.0).max(far(|point| point.1))
}

fn find(name: &str) -> Option<&'static Figure> {
    let name = plain(name);
    let is = |wanted: &str| FIGURES.iter().find(|figure| figure.names.iter().any(|one| plain(one) == wanted));
    is(&name).or_else(|| is(name.strip_suffix('s').filter(|one| one.len() >= 4)?))
}

/// Small letters without accents, spaces, `-` or `_`.
fn plain(name: &str) -> String {
    let letter = |c: char| match c {
        'á' | 'à' | 'â' | 'ã' => 'a',
        'é' | 'ê' => 'e',
        'í' => 'i',
        'ó' | 'ô' | 'õ' => 'o',
        'ú' | 'ü' => 'u',
        'ç' => 'c',
        c => c,
    };
    name.to_lowercase().chars().filter(|c| c.is_alphanumeric()).map(letter).collect()
}

/// `darker` shades from `color`, and as many the other way when there are none left: a detail always differs from what it is on.
fn shaded(color: Color, darker: i8) -> Color {
    let shade = color.shade as i8;
    match color.hue {
        _ if darker == 0 => color,
        Hue::White => Color::new(Hue::Gray, 3),
        Hue::Black => Color::new(Hue::Gray, 4),
        hue => Color::new(hue, [shade + darker, shade - darker].into_iter().find(|shade| (1..=5).contains(shade)).unwrap_or(3) as u8),
    }
}

/// Lost on a white board without a line around it.
fn is_pale(color: Color) -> bool {
    match color.hue {
        Hue::White => true,
        Hue::Black => false,
        Hue::Gray => color.shade <= 2,
        _ => color.shade == 1,
    }
}

fn read(text: &'static str) -> Result<Vec<Figure>, String> {
    let mut figures: Vec<Figure> = Vec::new();
    for line in text.lines().filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let bad = || format!("{line:?}");
        if let Some(head) = line.strip_prefix('=') {
            let mut parts = head.split(';').map(str::trim);
            let mut next = || parts.next().ok_or_else(bad);
            let (names, ratio, other) = (next()?, next()?, next()?);
            figures.push(Figure {
                names: names.split(',').map(str::trim).collect(),
                ratio: ratio.trim_start_matches('*').parse().map_err(|_| bad())?,
                stretches: ratio.starts_with('*'),
                other: Color::read(other).ok_or_else(bad)?,
                shapes: Vec::new(),
            });
        } else {
            let figure = figures.last_mut().ok_or_else(bad)?;
            shape(line, figure.ratio, figure.ratio).ok_or_else(bad)?;
            figure.shapes.push(line);
        }
    }
    Ok(figures)
}

/// `ratio` is the one that the figure is written for, and `shown` that of the box it comes into.
fn shape(line: &str, ratio: f64, shown: f64) -> Option<Drawn> {
    let mut words = line.split_whitespace();
    let (kind, colors) = (words.next()?, words.next()?);
    let words: Vec<&str> = words.collect();
    let numbers = || words.iter().map(|word| word.parse::<f64>().ok()).collect::<Option<Vec<f64>>>();
    let kind = match kind {
        "oval" => Kind::Oval(numbers()?.try_into().ok()?),
        "burst" | "petals" | "teeth" => {
            let [cx, cy, outer, inner, count] = numbers()?.try_into().ok()?;
            // How far out, how far around (of one part), and whether it is a corner.
            let part: &[(f64, f64, bool)] = match kind {
                "burst" => &[(outer, 0.0, true), (inner, 0.5, true)],
                "teeth" => &[(outer, -0.16, true), (outer, 0.16, true), (inner, 0.28, true), (inner, 0.72, true)],
                _ => &[(inner, -0.5, true), (outer * 0.85, -0.3, false), (outer, 0.0, false), (outer * 0.85, 0.3, false)],
            };
            let step = std::f64::consts::TAU / count;
            let points: Vec<_> = (0..count as usize)
                .flat_map(|n| part.iter().map(move |&(far, around, corner)| (far, (n as f64 + around) * step, corner)))
                .map(|(far, turn, corner)| ((cx + far * turn.sin(), cy - far * ratio * turn.cos()), corner))
                .collect();
            Kind::Closed(smoothed(&points, true, shown))
        }
        _ => {
            let point = |word: &&str| {
                let (x, y) = word.trim_end_matches('!').split_once(',')?;
                Some(((x.parse().ok()?, y.parse().ok()?), word.ends_with('!')))
            };
            let points = words.iter().map(point).collect::<Option<Vec<(Point, bool)>>>()?;
            let straight = || points.iter().map(|point| point.0).collect();
            match kind {
                "shape" => Kind::Closed(straight()),
                "round" => Kind::Closed(smoothed(&points, true, shown)),
                "puff" => Kind::Closed(puffed(&points, ratio, shown)),
                "line" => Kind::Open { points: straight(), smooth: false },
                "wave" => Kind::Open { points: smoothed(&points, false, shown), smooth: true },
                _ => return None,
            }
        }
    };
    let (fill, line) = colors.split_once('/').map_or((colors, None), |(fill, line)| (fill, Some(line)));
    Some(Drawn { kind, fill: tone(fill)?, line: line.map(|line| tone(line).ok_or(())).transpose().ok()? })
}

fn tone(word: &str) -> Option<Tone> {
    let name = word.trim_end_matches(['+', '-']);
    let signs = &word[name.len()..];
    let darker = signs.matches('+').count() as i8 - signs.matches('-').count() as i8;
    match name {
        "1" | "2" => Some(Tone::Of { second: name == "2", darker }),
        _ => Color::read(word).map(Tone::Own),
    }
}

/// A curve through the points, that turns sharply only at those with `true`. `shown` tells the angles in a box that is no square.
fn smoothed(points: &[(Point, bool)], closed: bool, shown: f64) -> Vec<Point> {
    let count = points.len();
    let sides = if closed { count } else { count - 1 };
    let at = |n: usize| points[n % count].0;
    // Along the curve at a point where it does not turn.
    let along = |n: usize| {
        let ends = !closed && (n == 0 || n == count - 1);
        let (a, b) = (at(n + count - 1), at(n + 1));
        (!ends && !points[n % count].1).then_some(((b.0 - a.0) / 2.0, (b.1 - a.1) / 2.0))
    };
    let mut curve = Vec::new();
    for side in 0..sides {
        let (from, to) = (at(side), at(side + 1));
        let chord = (to.0 - from.0, to.1 - from.1);
        let free = |other: Point| (1.5 * chord.0 - other.0 / 2.0, 1.5 * chord.1 - other.1 / 2.0);
        let (a, b) = match (along(side), along(side + 1)) {
            (None, None) => {
                curve.push(from);
                continue;
            }
            (Some(a), Some(b)) => (a, b),
            (Some(a), None) => (a, free(a)),
            (None, Some(b)) => (free(b), b),
        };
        let place = |t: f64| {
            let (t2, t3) = (t * t, t * t * t);
            let mix = |p: f64, a: f64, q: f64, b: f64| (2.0 * t3 - 3.0 * t2 + 1.0) * p + (t3 - 2.0 * t2 + t) * a + (3.0 * t2 - 2.0 * t3) * q + (t3 - t2) * b;
            (mix(from.0, a.0, to.0, b.0), mix(from.1, a.1, to.1, b.1))
        };
        curve.extend(few(place, shown));
    }
    if !closed {
        curve.push(at(count - 1));
    }
    curve
}

/// The start of a curve, that goes from 0 to 1, and as few points of it as keep to [`TURN`] and [`OFF`].
fn few(place: impl Fn(f64) -> Point, shown: f64) -> Vec<Point> {
    const FINE: usize = 64;
    let fine: Vec<Point> = (0..=FINE).map(|n| place(n as f64 / FINE as f64)).collect();
    // Which way each little part goes, and how long it is.
    let ways: Vec<(f64, f64)> = fine
        .windows(2)
        .map(|two| ((two[1].0 - two[0].0) * shown, two[1].1 - two[0].1))
        .map(|(across, down)| (down.atan2(across), across.hypot(down) / shown.max(1.0)))
        .collect();
    // How much of a part each of them takes: an arc is off its chord by an eighth of its length times its turn.
    let takes: Vec<f64> = ways
        .windows(2)
        .map(|two| ((two[1].0 - two[0].0).sin().atan2((two[1].0 - two[0].0).cos()).abs(), two[1].1))
        .map(|(turn, long)| (turn.to_degrees() / TURN).max((turn * long / (8.0 * OFF)).sqrt()))
        .collect();
    let all: f64 = takes.iter().sum();
    let parts = all.ceil().max(1.0);
    let (mut points, mut taken) = (vec![fine[0]], 0.0);
    for (n, take) in takes.iter().enumerate() {
        taken += take;
        if taken >= all / parts && points.len() < parts as usize {
            taken -= all / parts;
            points.push(fine[n + 1]);
        }
    }
    points
}

/// Every side is an arc that goes out, but the one after a point with `true`.
fn puffed(points: &[(Point, bool)], ratio: f64, shown: f64) -> Vec<Point> {
    let mut edge = Vec::new();
    for (n, &(from, straight)) in points.iter().enumerate() {
        let to = points[(n + 1) % points.len()].0;
        if straight {
            edge.push(from);
            continue;
        }
        // Where across and down are alike.
        let half = ((to.0 - from.0) * ratio / 2.0, (to.1 - from.1) / 2.0);
        let turn = (PUFF / 2.0).to_radians();
        let place = |t: f64| {
            let (sin, cos) = ((2.0 * t - 1.0) * turn).sin_cos();
            let (along, out) = (sin / turn.sin(), (cos - turn.cos()) / turn.sin());
            let at = (half.0 * along + half.1 * out, half.1 * along - half.0 * out);
            ((from.0 + to.0) / 2.0 + at.0 / ratio, (from.1 + to.1) / 2.0 + at.1)
        };
        edge.extend(few(place, shown));
    }
    edge
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLUE: Color = Color::new(Hue::Blue, 4);

    fn drawn(name: &str, w: f64, h: f64) -> Vec<Shape> {
        figure(name, Rect { x: 100.0, y: 200.0, w, h }, BLUE, None).unwrap_or_else(|| panic!("{name}"))
    }

    fn places(shape: &Shape) -> Vec<Point> {
        match shape {
            Shape::Ellipse { at, .. } => vec![(at.x, at.y), (at.x + at.w, at.y + at.h)],
            Shape::Polygon { points, .. } | Shape::Line { points, .. } => points.clone(),
            other => panic!("{other:?} is for the hands"),
        }
    }

    #[test]
    fn every_figure_is_a_few_shapes_inside_its_box() {
        for (name, (w, h)) in names().iter().flat_map(|name| [(300.0, 300.0), (800.0, 150.0), (150.0, 400.0)].map(|size| (name, size))) {
            let shapes = drawn(name, w, h);
            assert!((1..=6).contains(&shapes.len()), "{name}: {}", shapes.len());
            let points: Vec<Point> = shapes.iter().flat_map(places).collect();
            // A curve may go a little over the edge.
            let inside = |(x, y): &Point| (100.0 - w * 0.05..=100.0 + w * 1.05).contains(x) && (200.0 - h * 0.05..=200.0 + h * 1.05).contains(y);
            assert!(points.iter().all(inside), "{name}: {points:?}");
            assert!(points.iter().any(|point| point.1 > 200.0 + h * 0.93), "{name} floats");
            for shape in &shapes {
                let least = if matches!(shape, Shape::Polygon { .. }) { 3 } else { 2 };
                assert!((least..=MOST).contains(&places(shape).len()), "{name}: {shape:?}");
            }
        }
    }

    #[test]
    fn names_are_one_plain_word_and_belong_to_one_figure() {
        let mut all: Vec<String> = FIGURES.iter().flat_map(|figure| figure.names.iter().map(|name| plain(name))).collect();
        let count = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), count);
        assert!(names().iter().all(|name| name.chars().all(|c| c.is_ascii_lowercase())), "{:?}", names());
    }

    #[test]
    fn a_thing_is_found_by_its_other_names_and_an_unknown_one_is_none() {
        for (said, same) in [("plants", ""), ("mars", ""), ("Árvores", "arvore"), ("wind_turbine", "turbina"), ("guarda-chuva", "guardachuva"), ("cats", "gato"), ("Mountains", "montanha"), ("bus", "")] {
            assert_eq!(find(said).map(|figure| figure.names[0]), Some(same).filter(|same| !same.is_empty()), "{said}");
        }
        assert!(figure("", Rect { x: 0.0, y: 0.0, w: 9.0, h: 9.0 }, BLUE, None).is_none());
    }

    #[test]
    fn nothing_pale_is_without_a_line_around_it() {
        let pale = Color::new(Hue::White, 3);
        for name in names() {
            for shape in figure(name, Rect { x: 0.0, y: 0.0, w: 300.0, h: 300.0 }, pale, Some(pale)).unwrap() {
                if let Shape::Ellipse { paint, .. } | Shape::Polygon { paint, .. } = shape {
                    assert!(!is_pale(paint.fill) || !is_pale(paint.line), "{name}: {paint:?}");
                }
            }
        }
    }

    #[test]
    fn a_house_keeps_its_form_in_a_wide_box_and_water_fills_it() {
        let across = |shapes: &[Shape]| {
            let x: Vec<f64> = shapes.iter().flat_map(places).map(|point| point.0).collect();
            x.iter().copied().fold(f64::MIN, f64::max) - x.iter().copied().fold(f64::MAX, f64::min)
        };
        assert!(across(&drawn("casa", 800.0, 100.0)) < 140.0);
        assert!(across(&drawn("agua", 800.0, 100.0)) > 795.0);
    }

    #[test]
    fn a_small_figure_goes_without_its_dots() {
        assert!(drawn("gato", 20.0, 20.0).len() < drawn("gato", 200.0, 200.0).len());
        // But never without anything: an empty figure would look like one that was drawn.
        for name in names() {
            for (w, h) in [(5.0, 5.0), (1.0, 1.0), (300.0, 1.0), (1.0, 300.0)] {
                assert!(!drawn(name, w, h).is_empty(), "{name} in {w} by {h}");
            }
        }
    }

    #[test]
    fn a_curve_has_no_corners_and_few_points() {
        let far = std::f64::consts::TAU / 4.0;
        let arc = few(|t| ((t * far).sin() * 50.0, (t * far).cos() * 100.0), 2.0);
        // A quarter of a ring as large as the box: no point turns much, no way between two is far off, and there are not many.
        assert!((6..=10).contains(&arc.len()), "{arc:?}");
        let ring: Vec<Point> = arc.iter().map(|&(x, y)| (x * 2.0, y)).collect();
        for two in ring.windows(2) {
            // The box is 200 wide here, and `OFF` is for a hundred: a little over it, as the parts are never quite even.
            let off = (100.0 - ((two[0].0 + two[1].0) / 2.0).hypot((two[0].1 + two[1].1) / 2.0)) / 2.0;
            assert!((0.0..OFF * 1.5).contains(&off), "{off}: {arc:?}");
        }
        let line = Shape::Line { points: ring, color: BLUE, smooth: true };
        assert_eq!(cost(&[line]).0, 0, "{arc:?}");
        // One that is long and turns little is not left as two straight strokes.
        assert!(few(|t| (t * 100.0, t * (1.0 - t) * 30.0), 1.0).len() >= 3);
        for name in names() {
            let (corners, _, _) = cost(&drawn(name, 200.0, 200.0));
            assert!(corners <= 50, "{name}: {corners}");
        }
        // A line around each of its puffs, and the flat side.
        for (w, h) in [(200.0, 200.0), (800.0, 150.0), (150.0, 400.0)] {
            assert!(cost(&drawn("nuvem", w, h)).0 <= 7, "{w} by {h}");
        }
    }

    /// Corners that the hands rest on, points, and how long the strokes are.
    fn cost(shapes: &[Shape]) -> (usize, usize, f64) {
        let (mut corners, mut points, mut long) = (0, 0, 0.0);
        for shape in shapes {
            let mut line = places(shape);
            match shape {
                Shape::Ellipse { .. } => continue,
                Shape::Polygon { .. } => line.push(line[0]),
                _ => {}
            }
            points += line.len();
            long += line.windows(2).map(|two| (two[1].0 - two[0].0).hypot(two[1].1 - two[0].1)).sum::<f64>();
            let turn = |a: Point, b: Point, c: Point| {
                let turn = (c.1 - b.1).atan2(c.0 - b.0) - (b.1 - a.1).atan2(b.0 - a.0);
                turn.sin().atan2(turn.cos()).abs().to_degrees()
            };
            corners += line.windows(3).filter(|three| turn(three[0], three[1], three[2]) > 20.0).count();
        }
        (corners, points, long)
    }

    /// What each figure costs the hands in a box of 200 by 200, and the catalogue as one picture: `-- prints_the_sheet --ignored --nocapture`.
    #[test]
    #[ignore = "it proves nothing by itself"]
    fn prints_the_sheet() {
        let hex = |color: Color| color.rgb().iter().map(|part| format!("{part:02x}")).collect::<String>();
        println!("SVG <svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1600\" height=\"1400\"><rect width=\"100%\" height=\"100%\" fill=\"#fff\"/>");
        for (n, name) in names().iter().enumerate() {
            let at = Rect { x: (n % 8) as f64 * 200.0 + 20.0, y: (n / 8) as f64 * 200.0 + 20.0, w: 160.0, h: 160.0 };
            for shape in figure(name, at, BLUE, None).unwrap() {
                let list = places(&shape).iter().map(|(x, y)| format!("{x:.1},{y:.1}")).collect::<Vec<_>>().join(" ");
                match shape {
                    Shape::Ellipse { at, paint } => println!(
                        "SVG <ellipse cx=\"{:.1}\" cy=\"{:.1}\" rx=\"{:.1}\" ry=\"{:.1}\" fill=\"#{}\" stroke=\"#{}\" stroke-width=\"2\"/>",
                        at.x + at.w / 2.0, at.y + at.h / 2.0, at.w / 2.0, at.h / 2.0, hex(paint.fill), hex(paint.line)
                    ),
                    Shape::Polygon { paint, .. } => println!("SVG <polygon points=\"{list}\" fill=\"#{}\" stroke=\"#{}\" stroke-width=\"2\"/>", hex(paint.fill), hex(paint.line)),
                    Shape::Line { color, .. } => println!("SVG <polyline points=\"{list}\" fill=\"none\" stroke=\"#{}\" stroke-width=\"2\"/>", hex(color)),
                    other => panic!("{other:?}"),
                }
            }
        }
        println!("SVG </svg>");
        for figure in FIGURES.iter() {
            let boxes: &[(f64, f64)] = if figure.stretches { &[(200.0, 200.0), (800.0, 150.0), (150.0, 400.0)] } else { &[(200.0, 200.0)] };
            for &(w, h) in boxes {
                let shapes = drawn(figure.names[0], w, h);
                let (corners, points, long) = cost(&shapes);
                println!("COST {} {w}x{h} {} {points} {corners} {long:.0}", figure.names[0], shapes.len());
            }
        }
    }
}
