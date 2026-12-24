// SPDX-License-Identifier: GPL-3.0-or-later
//! A drawing as lines of text: what is where, and in which colour. Whoever writes them says nothing of tools, clicks or the screen.
//!
//! `scene` begins it and `end` ends it; only between the two are its words commands. The places are in units of a thousandth of the
//! width of the free area, down as well as across, so that a square has two like sides: x goes from 0 to 1000, and y from 0 to the
//! height that [`Area::height`] tells. What is drawn later is in front.

use crate::{scan, text};

/// The width of the free area in its own units.
pub const WIDTH: f64 = 1000.0;
/// The most points of a shape, and the most letters of a text.
pub const MOST_POINTS: usize = 24;
pub const MOST_LETTERS: usize = 60;

/// Where something is, in the units of the scene.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub type Point = (f64, f64);

/// The free area on the screen, in its logical points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Area {
    /// How far down the units go.
    pub fn height(&self) -> f64 {
        (WIDTH * self.h / self.w).floor()
    }

    pub fn screen(&self, (x, y): Point) -> Point {
        let unit = self.w / WIDTH;
        (self.x + x * unit, self.y + y * unit)
    }
}

/// The families of colours that drawing apps offer. `Shade` tells how dark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hue {
    White,
    Black,
    Gray,
    Brown,
    Red,
    Pink,
    Purple,
    Violet,
    Blue,
    Cyan,
    Teal,
    Green,
    Yellow,
    Orange,
}

/// From 1, the lightest, to 5, the darkest. White and black have only one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    pub hue: Hue,
    pub shade: u8,
}

impl Color {
    pub const fn new(hue: Hue, shade: u8) -> Self {
        Self { hue, shade }
    }

    /// `blue`, `blue2`. Without a number it is the middle one.
    pub fn read(word: &str) -> Option<Self> {
        let word = word.trim().to_ascii_lowercase();
        let name = word.trim_end_matches(|c: char| c.is_ascii_digit());
        let shade = match &word[name.len()..] {
            "" => 3,
            digits => digits.parse().ok().filter(|shade| (1..=5).contains(shade))?,
        };
        let hue = match name {
            "white" => Hue::White,
            "black" => Hue::Black,
            "gray" | "grey" => Hue::Gray,
            "brown" | "bronze" => Hue::Brown,
            "red" => Hue::Red,
            "pink" => Hue::Pink,
            "purple" | "grape" => Hue::Purple,
            "violet" => Hue::Violet,
            "blue" => Hue::Blue,
            "cyan" => Hue::Cyan,
            "teal" => Hue::Teal,
            "green" => Hue::Green,
            "yellow" => Hue::Yellow,
            "orange" => Hue::Orange,
            _ => return None,
        };
        Some(Self::new(hue, shade))
    }

    /// What it is on the screen, in the palette of Excalidraw, whose names and shades these are.
    pub fn rgb(self) -> [u8; 3] {
        let shades: [u32; 5] = match self.hue {
            Hue::White => [0xff_ff_ff; 5],
            Hue::Black => [0x1e_1e_1e; 5],
            Hue::Gray => [0xf8_f9_fa, 0xe9_ec_ef, 0xce_d4_da, 0x86_8e_96, 0x34_3a_40],
            Hue::Brown => [0xf8_f1_ee, 0xea_dd_d7, 0xd2_ba_b0, 0xa1_80_72, 0x84_63_58],
            Hue::Red => [0xff_f5_f5, 0xff_c9_c9, 0xff_87_87, 0xfa_52_52, 0xe0_31_31],
            Hue::Pink => [0xff_f0_f6, 0xfc_c2_d7, 0xf7_83_ac, 0xe6_49_80, 0xc2_25_5c],
            Hue::Purple => [0xf8_f0_fc, 0xee_be_fa, 0xda_77_f2, 0xbe_4b_db, 0x9c_36_b5],
            Hue::Violet => [0xf3_f0_ff, 0xd0_bf_ff, 0x97_75_fa, 0x79_50_f2, 0x67_41_d9],
            Hue::Blue => [0xe7_f5_ff, 0xa5_d8_ff, 0x4d_ab_f7, 0x22_8b_e6, 0x19_71_c2],
            Hue::Cyan => [0xe3_fa_fc, 0x99_e9_f2, 0x3b_c9_db, 0x15_aa_bf, 0x0c_85_99],
            Hue::Teal => [0xe6_fc_f5, 0x96_f2_d7, 0x38_d9_a9, 0x12_b8_86, 0x09_92_68],
            Hue::Green => [0xeb_fb_ee, 0xb2_f2_bb, 0x69_db_7c, 0x40_c0_57, 0x2f_9e_44],
            Hue::Yellow => [0xff_f9_db, 0xff_ec_99, 0xff_d4_3b, 0xfa_b0_05, 0xf0_8c_00],
            Hue::Orange => [0xff_f4_e6, 0xff_d8_a8, 0xff_a9_4d, 0xfd_7e_14, 0xe8_59_0c],
        };
        let [_, r, g, b] = shades[usize::from(self.shade.clamp(1, 5)) - 1].to_be_bytes();
        [r, g, b]
    }
}

/// The simple things that a figure is made of and that hands can draw. In this order they come from behind to the front.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Ellipse { at: Rect, paint: Paint },
    Rectangle { at: Rect, paint: Paint },
    /// Closed: the last point goes to the first one by itself.
    Polygon { points: Vec<Point>, paint: Paint },
    /// Open, with straight parts when it is not `smooth`.
    Line { points: Vec<Point>, color: Color, smooth: bool },
    Arrow { from: Point, to: Point, color: Color },
    /// Around the point `at`.
    Text { at: Point, text: String, color: Color, size: Size },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paint {
    pub fill: Color,
    /// In the colour of the fill, shapes that overlap become one.
    pub line: Color,
}

impl Paint {
    pub const fn plain(color: Color) -> Self {
        Self { fill: color, line: color }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Size {
    Name,
    Title,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Illustration,
    Diagram,
}

/// One line of a drawing.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Scene(Kind),
    /// A piece of the catalogue, in the box that it fills. Whether there is one of this name is for the catalogue to tell.
    Figure { name: String, at: Rect, color: Color, other: Option<Color> },
    Free { points: Vec<Point>, color: Color },
    Line { points: Vec<Point>, color: Color },
    Arrow { from: Point, to: Point, text: Option<String> },
    Box { at: Rect, color: Color, text: String },
    Label { at: Point, text: String },
    Title { text: String },
    End,
}

/// The kind that a line begins a drawing with. `None` for a line that does not begin one, and an error for one that nearly does.
pub(crate) fn begins(line: &str) -> Option<Result<Part, String>> {
    let rest = line.trim().strip_prefix("scene ")?;
    Some(match rest.trim().to_lowercase().as_str() {
        "ilustracao" | "ilustração" | "illustration" => Ok(Part::Scene(Kind::Illustration)),
        "diagrama" | "diagram" => Ok(Part::Scene(Kind::Diagram)),
        _ => Err("scene needs ilustracao or diagrama".into()),
    })
}

/// A line of a drawing with a word that is none here, like `circle 50 50 20`. It was meant to be drawn, so nobody may pass it over in
/// silence. A sentence has no two numbers next to each other.
pub(crate) fn invented(line: &str) -> Option<Result<Part, String>> {
    let mut words = line.split_whitespace();
    let is_verb = words.next()?.chars().all(|c| c.is_ascii_lowercase());
    let numbers: Vec<bool> = words.map(|word| word.parse::<f64>().is_ok()).collect();
    (is_verb && numbers.windows(2).any(|two| two == [true, true])).then(|| Err("there is no such line in a scene".into()))
}

/// One line between `scene` and `end`. `None` for what is no line of a drawing. The places may be a little outside: they are brought in.
pub(crate) fn part(line: &str, height: f64) -> Option<Result<Part, String>> {
    let (verb, _) = scan::verb(line)?;
    if !["fig", "free", "line", "arrow", "box", "label", "title", "end"].contains(&verb) {
        return None;
    }
    Some(read(verb, line, height))
}

fn read(verb: &str, line: &str, height: f64) -> Result<Part, String> {
    let words = scan::words(line).ok_or("unterminated quoted string")?;
    let mut words = words[1..].iter().map(String::as_str);
    let part = match verb {
        "fig" => {
            let name = words.next().filter(|name| scan::is_a_tag(name)).ok_or("fig needs a name first: fig NAME X Y W H COLOUR [COLOUR]")?;
            let at = rect(&mut words, height)?;
            let color = color(words.next())?;
            let other = words.next().map(|word| self::color(Some(word))).transpose()?;
            Part::Figure { name: name.to_lowercase(), at, color, other }
        }
        "free" => {
            let color = color(words.next())?;
            Part::Free { points: points(&mut words, height, 3)?, color }
        }
        "line" => {
            let color = color(words.next())?;
            Part::Line { points: points(&mut words, height, 2)?, color }
        }
        "arrow" => {
            let (from, to) = (point(&mut words, height)?, point(&mut words, height)?);
            if from == to {
                return Err("the two ends of an arrow are one place".into());
            }
            Part::Arrow { from, to, text: words.next().map(letters).transpose()? }
        }
        "box" => Part::Box { at: rect(&mut words, height)?, color: color(words.next())?, text: letters(words.next().unwrap_or_default())? },
        "label" => Part::Label { at: point(&mut words, height)?, text: letters(words.next().unwrap_or_default())? },
        "title" => Part::Title { text: letters(words.next().unwrap_or_default())? },
        _ => Part::End,
    };
    match words.next() {
        Some(_) => Err(format!("{verb} has more than it takes, or its text needs quotes")),
        None => Ok(part),
    }
}

fn letters(said: &str) -> Result<String, String> {
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    let printable = text::is_printable(&said);
    if said.is_empty() || !printable || said.chars().count() > MOST_LETTERS { Err(format!("a text has 1 to {MOST_LETTERS} letters, in quotes")) } else { Ok(said) }
}

fn color(word: Option<&str>) -> Result<Color, String> {
    let word = word.ok_or("a colour is missing")?;
    Color::read(word).ok_or_else(|| format!("{word:?} is no colour here"))
}

/// Up to this much outside still counts, at the edge.
const BESIDE: f64 = 60.0;

fn number(word: Option<&str>, most: f64) -> Result<f64, String> {
    let word = word.ok_or("a place is missing")?.trim_end_matches(',');
    let is_one = scan::num(word) == Some(word.len());
    let value = word.parse::<f64>().ok().filter(|_| is_one).ok_or_else(|| format!("{word:?} is no number"))?;
    if (-BESIDE..=most + BESIDE).contains(&value) { Ok(value.clamp(0.0, most)) } else { Err(format!("{word} is outside: 0 to {most}")) }
}

fn point<'a>(words: &mut impl Iterator<Item = &'a str>, height: f64) -> Result<Point, String> {
    Ok((number(words.next(), WIDTH)?, number(words.next(), height)?))
}

fn rect<'a>(words: &mut impl Iterator<Item = &'a str>, height: f64) -> Result<Rect, String> {
    let (x, y) = point(words, height)?;
    let (w, h) = (number(words.next(), WIDTH)?, number(words.next(), height)?);
    let at = Rect { x, y, w: w.min(WIDTH - x), h: h.min(height - y) };
    if at.w < 5.0 || at.h < 5.0 { Err("that is too small to be seen, or outside".into()) } else { Ok(at) }
}

fn points<'a>(words: &mut impl Iterator<Item = &'a str>, height: f64, least: usize) -> Result<Vec<Point>, String> {
    let mut points: Vec<Point> = Vec::new();
    while let Some(x) = words.next() {
        let next = (number(Some(x), WIDTH)?, number(words.next(), height)?);
        if points.last() != Some(&next) {
            points.push(next);
        }
    }
    if points.len() > 2 && points.first() == points.last() && least > 2 {
        points.pop();
    }
    if (least..=MOST_POINTS).contains(&points.len()) { Ok(points) } else { Err(format!("this takes {least} to {MOST_POINTS} different points")) }
}
