//! The colours, radii, letters and shadows written by hand in a source
//! (what counts: `tests/ceilings.rs`).

use std::collections::{BTreeMap, BTreeSet};

use super::Source;
use super::text;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Color,
    Radius,
    Letter,
    Shadow,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Color, Kind::Radius, Kind::Letter, Kind::Shadow];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Color => "color",
            Kind::Radius => "radius",
            Kind::Letter => "letter",
            Kind::Shadow => "shadow",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub kind: Kind,
    pub file: String,
    pub line: usize,
    pub code: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum What {
    Word,
    Num(f64),
    Sign(u8),
}

#[derive(Debug, Clone, Copy)]
struct Tok<'a> {
    what: What,
    text: &'a str,
    at: usize,
}

impl Tok<'_> {
    fn is(&self, sign: u8) -> bool {
        self.what == What::Sign(sign)
    }

    fn end(&self) -> usize {
        self.at + self.text.len()
    }
}

fn tokens(code: &str) -> Vec<Tok<'_>> {
    let b = code.as_bytes();
    let mut out: Vec<Tok> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let word = |mut j: usize| {
            while b.get(j).is_some_and(|&c| c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80) {
                j += 1;
            }
            j
        };
        let (what, end) = if c.is_ascii_whitespace() {
            i += 1;
            continue;
        } else if c.is_ascii_digit() {
            let mut j = word(i);
            // `1.0` and `1.`, never the ranges `1..` nor a tuple's `x.0.1`.
            let field = out.last().is_some_and(|t| t.is(b'.'));
            if !field && b.get(j) == Some(&b'.') && b.get(j + 1).is_none_or(|n| n.is_ascii_digit()) {
                j = word(j + 1);
            } else if !field && b.get(j) == Some(&b'.') && !b.get(j + 1).is_some_and(|&n| n == b'.' || n == b'_' || n.is_ascii_alphabetic()) {
                j += 1;
            }
            (What::Num(number(&code[i..j])), j)
        } else if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 {
            (What::Word, word(i))
        } else {
            (What::Sign(c), i + 1)
        };
        out.push(Tok { what, text: &code[i..end], at: i });
        i = end;
    }
    out
}

fn number(text: &str) -> f64 {
    let t = text.replace('_', "");
    if let Some(hex) = t.strip_prefix("0x") {
        let digits: String = hex.chars().take_while(char::is_ascii_hexdigit).collect();
        return u64::from_str_radix(&digits, 16).map_or(0.0, |v| v as f64);
    }
    let t = ["f32", "f64", "u8", "u16", "u32", "u64", "usize", "i32", "i64", "i16", "i8", "isize"]
        .iter()
        .find_map(|s| t.strip_suffix(s))
        .unwrap_or(&t);
    t.parse().unwrap_or(0.0)
}

/// The index of the bracket that closes the one at `open` (or the last token).
fn close(t: &[Tok], open: usize) -> usize {
    let mut depth = 0i32;
    for (j, tok) in t.iter().enumerate().skip(open) {
        match tok.what {
            What::Sign(b'(' | b'[' | b'{') => depth += 1,
            What::Sign(b')' | b']' | b'}') => {
                depth -= 1;
                if depth == 0 {
                    return j;
                }
            }
            _ => {}
        }
    }
    t.len() - 1
}

/// One past the expression that starts at `from`: its `,`, `;` or the
/// bracket around it.
fn expr_end(t: &[Tok], from: usize) -> usize {
    let mut j = from;
    while j < t.len() {
        match t[j].what {
            What::Sign(b'(' | b'[' | b'{') => j = close(t, j),
            What::Sign(b')' | b']' | b'}' | b',' | b';') => return j,
            _ => {}
        }
        j += 1;
    }
    t.len()
}

/// The arguments between the brackets at `open`, as token spans.
fn args(t: &[Tok], open: usize) -> Vec<(usize, usize)> {
    let end = close(t, open);
    let (mut out, mut from) = (Vec::new(), open + 1);
    while from < end {
        let to = expr_end(t, from).min(end);
        if to > from {
            out.push((from, to));
        }
        from = to + 1;
    }
    out
}

/// Nothing but numbers and their arithmetic.
fn constant(t: &[Tok], (from, to): (usize, usize)) -> bool {
    let mut any = false;
    t[from..to].iter().all(|x| match x.what {
        What::Num(_) => {
            any = true;
            true
        }
        What::Word => matches!(x.text, "as" | "f32" | "f64" | "u8" | "u32"),
        What::Sign(c) => b"+-*/()".contains(&c),
    }) && any
}

/// The value a number stands for on its own in an expression: not a count,
/// an index, a field, the other side of a comparison, nor what a value from
/// elsewhere is halved or inset by.
fn standing(t: &[Tok], i: usize) -> Option<f64> {
    let What::Num(v) = t[i].what else { return None };
    let sign = |j: Option<usize>| {
        j.and_then(|j| t.get(j)).and_then(|x| match x.what {
            What::Sign(c) => Some(c),
            _ => None,
        })
    };
    let num = |j: usize| t.get(j).is_some_and(|x| matches!(x.what, What::Num(_)));
    let (before, before2) = (sign(i.checked_sub(1)), sign(i.checked_sub(2)));
    let (after, after2) = (sign(Some(i + 1)), sign(Some(i + 2)));
    if v == 0.0 || before == Some(b'.') || (after == Some(b'.') && after2 == Some(b'.')) {
        return None;
    }
    // `[f32; 4]`, `x[2]`
    if before == Some(b';') && after == Some(b']') {
        return None;
    }
    if before == Some(b'[') && after == Some(b']') && i >= 2 && (t[i - 2].what == What::Word || matches!(before2, Some(b')' | b']'))) {
        return None;
    }
    let arrow = before == Some(b'>') && before2 == Some(b'=');
    let compared = matches!(before, Some(b'<' | b'>')) && !arrow
        || before == Some(b'=') && matches!(before2, Some(b'=' | b'!' | b'<' | b'>'))
        || matches!(after, Some(b'<' | b'>'))
        || after == Some(b'=') && after2 != Some(b'>');
    if compared {
        return None;
    }
    let operand = |j: usize| {
        t.get(j).is_some_and(|x| match x.what {
            What::Num(_) => true,
            What::Word => !matches!(x.text, "return" | "else" | "in" | "if" | "match"),
            What::Sign(c) => c == b')' || c == b']',
        })
    };
    // Minus a number is that number.
    let unary = before == Some(b'-') && !(i >= 2 && operand(i - 2));
    let left = before.filter(|c| b"*/+-%".contains(c) && !unary).map(|c| (c, i >= 2 && num(i - 2)));
    let right = after.filter(|c| b"*/+-%".contains(c)).map(|c| (c, num(i + 2)));
    for (op, with_number) in [left, right].into_iter().flatten() {
        // `8.0 * scale` is still an 8; `width * 0.5` or `radius - 6.0` is geometry.
        if !with_number && !(op == b'*' && v >= 3.0) {
            return None;
        }
    }
    Some(v)
}

/// What the scan knows of the whole crate before it reads a file.
#[derive(Default)]
pub struct Names {
    /// Constants of a number written by hand, by name: where each is, or
    /// None when two files have one.
    consts: BTreeMap<String, Option<(usize, usize)>>,
    colors: BTreeSet<String>,
    shadows: BTreeSet<String>,
}

const COLOR_TYPES: [&str; 11] =
    ["Color", "ColorU8", "Srgb", "Srgba", "LinSrgba", "Rgb", "Rgba", "Color32", "Color3f", "Color4f", "PremultipliedColorU8"];

impl Names {
    /// `fn`s that make a colour (a shadow) out of numbers, and the constants.
    fn learn(&mut self, file: usize, t: &[Tok]) {
        for i in 0..t.len() {
            if t[i].text == "fn" && t.get(i + 1).is_some_and(|n| n.what == What::Word) {
                let Some(open) = (i + 2..t.len()).find(|&j| t[j].is(b'(')) else { continue };
                let end = close(t, open);
                if !(t.get(end + 1).is_some_and(|x| x.is(b'-')) && t.get(end + 2).is_some_and(|x| x.is(b'>'))) {
                    continue;
                }
                let takes = t[open..end].iter().any(|x| matches!(x.text, "f32" | "f64" | "u8" | "u32"));
                let ret = t[end + 3..].iter().take_while(|x| !x.is(b'{') && !x.is(b';') && x.text != "where");
                let Some(ret) = ret.last() else { continue };
                let name = t[i + 1].text.to_string();
                if takes && COLOR_TYPES.contains(&ret.text) {
                    self.colors.insert(name);
                } else if takes && ret.text == "Shadow" {
                    self.shadows.insert(name);
                }
            }
            if let Some((name, value)) = constant_at(t, i)
                && (value..expr_end(t, value)).any(|j| standing(t, j).is_some())
            {
                self.consts.entry(name.to_string()).and_modify(|e| *e = None).or_insert(Some((file, t[i].at)));
            }
        }
    }
}

/// `const NAME: f32 = value`: the name and the value's first token.
fn constant_at<'a>(t: &[Tok<'a>], i: usize) -> Option<(&'a str, usize)> {
    if !matches!(t[i].text, "const" | "static") {
        return None;
    }
    let ty = t.get(i + 1..i + 5)?;
    let number = ty[0].what == What::Word && ty[1].is(b':') && matches!(ty[2].text, "f32" | "f64" | "u8" | "u16" | "u32") && ty[3].is(b'=');
    number.then_some((ty[0].text, i + 5))
}

struct File<'a> {
    index: usize,
    t: &'a [Tok<'a>],
    names: &'a Names,
    /// This file's own constants.
    consts: BTreeMap<&'a str, usize>,
    /// (kind, from, to, the file it is in).
    out: Vec<(Kind, usize, usize, usize)>,
}

impl File<'_> {
    fn push(&mut self, kind: Kind, from: usize, to: usize) {
        self.out.push((kind, self.t[from].at, self.t[to.min(self.t.len() - 1)].end(), self.index));
    }

    /// Whether an expression has a number of its own, and the constant or
    /// the `let` that one of its names stands for has.
    fn numbers(&self, from: usize, to: usize, wrong: impl Fn(f64) -> bool) -> (bool, Vec<(usize, usize)>) {
        let t = self.t;
        let own = (from..to).any(|j| standing(t, j).is_some_and(&wrong));
        let mut elsewhere = Vec::new();
        for j in from..to {
            let alone = |k: Option<usize>| !k.and_then(|k| t.get(k)).is_some_and(|x| matches!(x.what, What::Sign(c) if b"*/+-%".contains(&c)));
            if t[j].what != What::Word || !alone(j.checked_sub(1)) || !alone(Some(j + 1)) {
                continue;
            }
            if j >= 1 && t[j - 1].is(b'.') || t.get(j + 1).is_some_and(|n| n.is(b'(') || n.is(b':') && t.get(j + 2).is_some_and(|m| m.is(b':'))) {
                continue;
            }
            // A path only when it is to this very file or crate.
            if j >= 3 && t[j - 1].is(b':') && t[j - 2].is(b':') && !matches!(t[j - 3].text, "Self" | "self" | "super") {
                continue;
            }
            if let Some(&at) = self.consts.get(t[j].text) {
                elsewhere.push((self.index, at));
            } else if let Some(Some(place)) = self.names.consts.get(t[j].text) {
                elsewhere.push(*place);
            } else if let Some(k) = (1..j).rev().find(|&k| t[k].text == t[j].text && (t[k - 1].text == "let" || t[k - 1].text == "mut")) {
                let value = (k + 1..expr_end(t, k + 1)).find(|&v| t[v].is(b'='));
                if value.is_some_and(|v| (v + 1..expr_end(t, v + 1)).any(|v| standing(t, v).is_some_and(&wrong))) {
                    elsewhere.push((self.index, t[k].at));
                }
            }
        }
        (own, elsewhere)
    }

    fn value(&mut self, kind: Kind, start: usize, from: usize, to: usize) {
        // A pill's round end (999) is geometry.
        let (own, elsewhere) = self.numbers(from, to, |v| kind != Kind::Radius || v < 500.0);
        if own {
            self.push(kind, start, to - 1);
        } else {
            self.out.extend(elsewhere.into_iter().map(|(file, at)| (kind, at, at + 1, file)));
        }
    }

    /// The value after `name:`, `name =` or `name: T =`, if that is what follows.
    fn assigned(&self, i: usize) -> Option<(usize, usize)> {
        let t = self.t;
        let next = t.get(i + 1)?;
        let mut from = i + 2;
        if next.is(b':') && !t.get(i + 2)?.is(b':') {
            // Past a type, when there is one.
            let end = expr_end(t, from);
            if let Some(eq) = (from..end).find(|&j| t[j].is(b'=') && !t[j - 1].is(b'=') && !t.get(j + 1).is_some_and(|n| n.is(b'=') || n.is(b'>')))
                && (from..eq).all(|j| !t[j].is(b'{') && !t[j].is(b'(') && !t[j].is(b'.'))
            {
                from = eq + 1;
            }
        } else if !(next.is(b'=') && !t.get(i + 2)?.is(b'=') && !t.get(i + 2)?.is(b'>')) {
            return None;
        }
        Some((from, expr_end(t, from)))
    }
}

fn is_radius(word: &str) -> bool {
    let w = word.to_ascii_lowercase();
    (w.contains("radius") || w.contains("radii") || w == "corner" || w == "corners" || w.ends_with("_corner"))
        && !w.contains("blur")
        && !w.contains("spread")
        && !w.contains("shadow")
}

/// Widgets with a letter of their own that `text::scan` does not follow.
const LETTERS: [&str; 6] = ["text_input", "search_input", "secure_input", "text_editor", "rich_text", "span"];

fn scan_file(f: &mut File, strings: &[(usize, String)]) {
    let t = f.t;
    for i in 0..t.len() {
        if t[i].what != What::Word {
            if let What::Num(v) = t[i].what {
                // `246.0 / 255.0`: a colour by its parts.
                if v == 255.0 && i >= 2 && t[i - 1].is(b'/') && matches!(t[i - 2].what, What::Num(n) if n > 0.0) {
                    f.push(Kind::Color, i - 2, i);
                }
            } else if t[i].is(b'[') {
                // `[0x25, 0x28, 0x32]`
                let a = args(t, i);
                let hex = |&(from, to): &(usize, usize)| to == from + 1 && t[from].text.starts_with("0x") && t[from].text.len() <= 6;
                if (3..=4).contains(&a.len()) && a.iter().all(hex) {
                    f.push(Kind::Color, i, close(t, i));
                }
            }
            continue;
        }
        let word = t[i].text;
        let after = |n: usize, sign: u8| t.get(i + n).is_some_and(|x| x.is(sign));
        let before = |sign: u8| i >= 1 && t[i - 1].is(sign);
        let declared = i >= 1 && matches!(t[i - 1].text, "fn" | "struct" | "enum" | "impl" | "for" | "mod" | "trait");
        let literal = after(1, b'{') && !declared && !(before(b'>') && i >= 2 && t[i - 2].is(b'-'));

        // Colours
        if COLOR_TYPES.contains(&word) {
            // `Color::name(..)`, `Srgb::<u8>::new(..)`, `Rgba([..])`
            let mut j = i + 1;
            let mut name = "";
            while t.get(j).is_some_and(|x| x.is(b':')) && t.get(j + 1).is_some_and(|x| x.is(b':')) {
                j += 2;
                if t.get(j).is_some_and(|x| x.is(b'<')) {
                    while t.get(j).is_some_and(|x| !x.is(b'>')) {
                        j += 1;
                    }
                    j += 1;
                } else if t.get(j).is_some_and(|x| x.what == What::Word) {
                    name = t[j].text;
                    j += 1;
                }
            }
            let makes = name.is_empty() || name == "new" || name == "from" || name.contains("rgb");
            if matches!(name, "WHITE" | "BLACK") {
                f.push(Kind::Color, i, j - 1);
            } else if makes && !declared && t.get(j).is_some_and(|x| x.is(b'(')) {
                let mut parts = args(t, j);
                if let [(from, _)] = parts[..]
                    && t[from].is(b'[')
                {
                    parts = args(t, from);
                }
                if !parts.is_empty() && parts.iter().take(3).all(|&p| constant(t, p)) {
                    f.push(Kind::Color, i, close(t, j));
                }
            } else if literal {
                // `Color { r: .., .. }`, `Color { a: 0.4, ..ink }`
                let fields = args(t, i + 1);
                let field = |n: &str| fields.iter().find(|(from, _)| t[*from].text == n && t.get(from + 1).is_some_and(|x| x.is(b':')));
                let rgb = ["r", "g", "b"].iter().all(|c| field(c).is_some_and(|&(from, to)| constant(t, (from + 2, to))));
                let alpha = field("a").is_some_and(|&(from, to)| f.numbers(from + 2, to, |v| v != 1.0).0);
                if rgb || alpha {
                    f.push(Kind::Color, i, close(t, i + 1));
                }
            }
        }
        let called = after(1, b'(') && !declared;
        if called && (f.names.colors.contains(word) || word == "over" || word == "scale_alpha")
            && args(t, i + 1).iter().any(|&(from, to)| f.numbers(from, to, |v| v != 1.0).0)
        {
            f.push(Kind::Color, i, close(t, i + 1));
        }

        // Shadows
        if word == "Shadow" && literal {
            let from = i + 2;
            let to = close(t, i + 1);
            // Its colour counts as a colour, not here.
            let mut own = false;
            for (from, to) in args(t, i + 1) {
                own |= t[from].text != "color" && f.numbers(from, to, |_| true).0;
            }
            if own {
                f.push(Kind::Shadow, i, to);
            } else {
                let (_, elsewhere) = f.numbers(from, to, |_| true);
                if !elsewhere.is_empty() {
                    f.push(Kind::Shadow, i, to);
                }
            }
        } else if word == "blur_radius"
            && let Some((from, to)) = f.assigned(i)
        {
            f.value(Kind::Shadow, i, from, to);
        } else if called && f.names.shadows.contains(word) && args(t, i + 1).iter().any(|&(from, to)| f.numbers(from, to, |_| true).0) {
            f.push(Kind::Shadow, i, close(t, i + 1));
        }

        // Radii
        if is_radius(word)
            && let Some((from, to)) = f.assigned(i)
        {
            f.value(Kind::Radius, i, from, to);
        }
        let radius_call = matches!(word, "radius" | "border_radius" | "corner_radius") && before(b'.') || word == "rounded" && (before(b'.') || before(b':'));
        if radius_call && called {
            let to = close(t, i + 1);
            f.value(Kind::Radius, i, i + 2, to);
        }
        if word == "Radius" && after(1, b':') && after(2, b':') && t.get(i + 3).is_some_and(|x| matches!(x.text, "new" | "from")) && after(4, b'(') {
            let to = close(t, i + 4);
            f.value(Kind::Radius, i, i + 5, to);
        }

        // Letters that `text::scan` does not see
        if (word == "Pixels" || word == "text_size" && before(b'.')) && called {
            let to = close(t, i + 1);
            f.value(Kind::Letter, i, i + 2, to);
        }
        if word == "Metrics" && after(1, b':') && after(2, b':') && t.get(i + 3).is_some_and(|x| x.text == "new") && after(4, b'(') {
            let to = close(t, i + 4);
            f.value(Kind::Letter, i, i + 5, to);
        }
        if word == "Text" && literal {
            for (from, to) in args(t, i + 1) {
                if t[from].text == "size" && t.get(from + 1).is_some_and(|x| x.is(b':')) {
                    f.value(Kind::Letter, from, from + 2, to);
                }
            }
        }
        if LETTERS.contains(&word) && called {
            // Its chain, up to `.size(..)`.
            let mut j = close(t, i + 1);
            while t.get(j + 1).is_some_and(|x| x.is(b'.')) && t.get(j + 3).is_some_and(|x| x.is(b'(')) {
                let to = close(t, j + 3);
                if t[j + 2].text == "size" {
                    f.value(Kind::Letter, j + 2, j + 4, to);
                }
                j = to;
            }
        }
    }
    for (at, s) in strings {
        for (kind, from, to) in in_string(s) {
            f.out.push((kind, at + from, at + to, f.index));
        }
    }
}

/// The colours (`#rrggbb`, `rgb(..)`) and the letters (`font-size="12"`)
/// written inside a string: a palette's value, an SVG, a style sheet.
fn in_string(s: &str) -> Vec<(Kind, usize, usize)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    for (i, _) in s.match_indices('#') {
        let len = b[i + 1..].iter().take_while(|c| c.is_ascii_hexdigit()).count();
        let ends = !b.get(i + 1 + len).is_some_and(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-');
        let starts = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || matches!(b[i - 1], b'#' | b'&' | b'(' | b'/'));
        let link = s[..i].trim_end_matches(['"', '\'', '\\']).ends_with("href=");
        // Three digits are a colour only as a whole value: `#123` may be an issue.
        let whole = (i == 0 || matches!(b[i - 1], b'"' | b'\'' | b':' | b'\\')) && b.get(i + 4).is_none_or(|c| matches!(c, b'"' | b'\'' | b';' | b'\\'));
        if ends && starts && !link && (len == 6 || len == 8 || len == 3 && whole) {
            out.push((Kind::Color, i, i + 1 + len));
        }
    }
    for name in ["rgb(", "rgba("] {
        for (i, _) in s.match_indices(name) {
            let own = i == 0 || !b[i - 1].is_ascii_alphanumeric();
            if own && s[i + name.len()..].trim_start().starts_with(|c: char| c.is_ascii_digit()) {
                out.push((Kind::Color, i, i + name.len()));
            }
        }
    }
    for (i, name) in s.match_indices("font-size") {
        if s[i + name.len()..].trim_start_matches(['=', '"', ':', ' ', '\\', '\'']).starts_with(|c: char| c.is_ascii_digit()) {
            out.push((Kind::Letter, i, i + name.len()));
        }
    }
    out
}

/// The values written by hand in the files of one crate.
pub fn scan(files: &[(String, String)], shared: &Names) -> Vec<Finding> {
    let sources: Vec<Source> = files.iter().map(|(_, src)| Source::new(src)).collect();
    let toks: Vec<Vec<Tok>> = sources.iter().map(|s| tokens(&s.code)).collect();
    let mut names = Names { colors: shared.colors.clone(), shadows: shared.shadows.clone(), ..Names::default() };
    for (i, t) in toks.iter().enumerate() {
        names.learn(i, t);
    }
    let mut spans = Vec::new();
    for (index, t) in toks.iter().enumerate() {
        let mut consts = BTreeMap::new();
        for i in 0..t.len() {
            if let Some((name, value)) = constant_at(t, i)
                && (value..expr_end(t, value)).any(|j| standing(t, j).is_some())
            {
                consts.insert(name, t[i].at);
            }
        }
        let mut f = File { index, t, names: &names, consts, out: Vec::new() };
        scan_file(&mut f, &sources[index].strings);
        spans.extend(f.out);
    }
    // One value counts once: the widest span takes the ones inside it.
    spans.sort_by_key(|&(kind, from, to, file)| (file, kind, from, std::cmp::Reverse(to)));
    let mut out = Vec::new();
    let mut last: Option<(usize, Kind, usize)> = None;
    for (kind, from, to, file) in spans {
        if last.is_some_and(|(f, k, end)| f == file && k == kind && from < end) {
            continue;
        }
        last = Some((file, kind, to));
        out.push(finding(&files[file], kind, text::line_of(&files[file].1, from)));
    }
    for (file, src) in files {
        let mut letters = Vec::new();
        text::scan(file, src, &mut letters);
        for l in letters {
            // The same `.size(..)` seen by both.
            if !out.iter().any(|f: &Finding| f.kind == Kind::Letter && f.file == l.file && f.line == l.line) {
                out.push(Finding { kind: Kind::Letter, file: l.file, line: l.line, code: l.code });
            }
        }
    }
    out.sort_by(|a, b| (&a.file, a.line, a.kind).cmp(&(&b.file, b.line, b.kind)));
    out
}

fn finding((file, src): &(String, String), kind: Kind, line: usize) -> Finding {
    let code = src.lines().nth(line - 1).unwrap_or_default().trim().chars().take(100).collect();
    Finding { kind, file: file.clone(), line, code }
}

/// The `fn`s of these files that make a colour or a shadow out of numbers,
/// for the crates that call them.
pub fn makers(files: &[(String, String)]) -> Names {
    let mut names = Names::default();
    for (i, (_, src)) in files.iter().enumerate() {
        names.learn(i, &tokens(&Source::new(src).code));
    }
    names.consts.clear();
    names
}
