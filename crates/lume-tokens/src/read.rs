//! `tokens.toml` read: the one reader of the build (`build.rs`) and of what
//! is tried out live (`live`), so that both refuse the same mistakes.

use std::collections::{BTreeMap, BTreeSet};

use toml::Table;
use toml::Value as Toml;

use crate::types::{Color, Ground, Ink, Pair, Paint, TextStyle, Weight};

type Result<T> = std::result::Result<T, String>;

/// The sets besides the file's own (`hoje`): a table each, with only what
/// differs.
pub const SETS: [&str; 1] = ["nevoa"];

/// Drawn before any accent or opacity is known: never a mix.
const PLAIN: [&str; 10] = [
    "palette.accent",
    "palette.panel",
    "palette.pill",
    "palette.fg",
    "palette.fg_subtle",
    "palette.card.bg",
    "palette.card.shadow",
    "palette.popup.edge",
    "palette.frame.line",
    "palette.control.on_accent",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Number(f32),
    Icon(u16),
    Text(String),
    Weight(Weight),
    Color(Color),
    Numbers(Vec<f32>),
    Size(f32, f32),
    Style(TextStyle),
    Paint(Paint),
    Pair(Box<Pair<Value>>),
}

impl Value {
    /// Its Rust type.
    pub fn ty(&self) -> String {
        match self {
            Value::Number(_) => "f32".into(),
            Value::Icon(_) => "u16".into(),
            Value::Text(_) => "&'static str".into(),
            Value::Weight(_) => "crate::Weight".into(),
            Value::Color(_) => "crate::Color".into(),
            Value::Numbers(n) => format!("[f32; {}]", n.len()),
            Value::Size(..) => "(f32, f32)".into(),
            Value::Style(_) => "crate::TextStyle".into(),
            Value::Paint(_) => "crate::Paint".into(),
            Value::Pair(p) => format!("crate::Pair<{}>", p.dark.ty()),
        }
    }
}

/// A set, by dotted path (`menu.row_h`).
#[derive(Debug)]
pub struct Read {
    pub visual: String,
    pub values: BTreeMap<String, Value>,
}

/// The set `visual` (else the file's own) of `text`, with `over` on top.
pub fn read(text: &str, visual: Option<&str>, over: Option<&Table>) -> Result<Read> {
    let mut root: Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let mut sets = BTreeMap::new();
    for name in SETS {
        if let Some(set) = root.remove(name) {
            sets.insert(name, table(&set, name)?.clone());
        }
    }
    let own = match root.remove("visual") {
        Some(Toml::String(s)) => s,
        _ => return Err("`visual` has to name the set in use".into()),
    };
    let mut over = over.cloned().unwrap_or_default();
    let visual = match over.remove("visual") {
        Some(Toml::String(s)) => s,
        Some(_) => return Err("`visual` is a set's name".into()),
        None => visual.unwrap_or(&own).to_string(),
    };
    if visual != "hoje" && !sets.contains_key(visual.as_str()) {
        return Err(format!("there is no set called `{visual}`"));
    }
    // Only here: a set, or a value tried out, may leave one behind.
    let (today, unused) = resolved(&root)?;
    if let Some(name) = unused {
        return Err(format!("base.{name}: no token takes it"));
    }
    // The set that is not in use has to be right too.
    let mut values = today.clone();
    for (name, set) in &sets {
        let mut with = root.clone();
        overlay(&mut with, set, "").map_err(|e| format!("{name}: {e}"))?;
        let resolved = resolve(&with).map_err(|e| format!("{name}: {e}"))?;
        same_types(&today, &resolved).map_err(|e| format!("{name}: {e}"))?;
        if *name == visual {
            root = with;
            values = resolved;
        }
    }
    if !over.is_empty() {
        overlay(&mut root, &over, "")?;
        values = resolve(&root)?;
        same_types(&today, &values)?;
    }
    Ok(Read { visual, values })
}

fn table<'a>(v: &'a Toml, at: &str) -> Result<&'a Table> {
    v.as_table().ok_or(format!("{at}: this is a table"))
}

fn same_types(a: &BTreeMap<String, Value>, b: &BTreeMap<String, Value>) -> Result<()> {
    for (path, value) in b {
        let (was, is) = (a.get(path).map(Value::ty).unwrap_or_default(), value.ty());
        if was != is {
            return Err(format!("{path}: it is a {was}, not a {is}"));
        }
    }
    Ok(())
}

/// `over` on top of `root`. What a value does not say stays as it was: the
/// other side of a pair, a style's line.
fn overlay(root: &mut Table, over: &Table, path: &str) -> Result<()> {
    for (key, value) in over {
        let at = join(path, key);
        let Some(old) = root.get_mut(key) else { return Err(format!("{at}: no token is called this")) };
        match (old, value) {
            (Toml::Table(old), Toml::Table(new)) if !is_value(old) => overlay(old, new, &at)?,
            (Toml::Table(old), Toml::Table(new)) if parts(old, new) => merge(old, new),
            // Of another shape it would pass for a table of tokens.
            (Toml::Table(old), Toml::Table(new)) if old.contains_key("emphasized") => {
                only(new, &["size", "line", "weight", "emphasized"]).map_err(|e| format!("{at}: {e}"))?;
            }
            (Toml::Table(old), _) if !is_value(old) => return Err(format!("{at}: this is a table of tokens")),
            (old, new) => *old = new.clone(),
        }
    }
    Ok(())
}

/// `new` says some of what `old` does, and nothing else.
fn parts(old: &Table, new: &Table) -> bool {
    new.keys().all(|k| old.contains_key(k))
}

fn merge(old: &mut Table, new: &Table) {
    for (key, value) in new {
        match (old.get_mut(key), value) {
            (Some(Toml::Table(old)), Toml::Table(new)) if parts(old, new) => merge(old, new),
            _ => {
                old.insert(key.clone(), value.clone());
            }
        }
    }
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() { key.to_string() } else { format!("{path}.{key}") }
}

/// A table that is one value, not a group of them.
fn is_value(t: &Table) -> bool {
    let side = |k: &String| k == "dark" || k == "light";
    t.keys().all(side) && !t.is_empty()
        || ["color", "over", "accent", "emphasized"].iter().any(|k| t.contains_key(*k)) && !t.values().any(Toml::is_table)
        || t.contains_key("w") && t.contains_key("h")
}

fn resolve(root: &Table) -> Result<BTreeMap<String, Value>> {
    resolved(root).map(|(values, _)| values)
}

/// The values, and the colour of `[base]` that none of them takes, if any.
fn resolved(root: &Table) -> Result<(BTreeMap<String, Value>, Option<String>)> {
    let of = |name: &str| root.get(name).ok_or(format!("[{name}] is missing")).and_then(|t| table(t, name)).cloned();
    let mut r = Reader { base: of("base")?, palette: of("palette")?, used: BTreeSet::new() };
    for name in r.base.keys() {
        r.raw(name).map_err(|e| format!("base.{name}: {e}"))?;
    }
    let mut out = BTreeMap::new();
    for (key, value) in root.iter().filter(|(k, _)| *k != "base") {
        r.token(&mut out, key, key, value)?;
    }
    for path in PLAIN {
        let mix = |v: &Value| matches!(v, Value::Paint(p) if !matches!(p, Paint::Color { .. }));
        if let Some(Value::Pair(p)) = out.get(path)
            && (mix(&p.dark) || mix(&p.light))
        {
            return Err(format!("{path}: this one is a plain colour, never a mix"));
        }
    }
    let unused = r.base.keys().find(|k| !r.used.contains(*k)).cloned();
    Ok((out, unused))
}

struct Reader {
    base: Table,
    palette: Table,
    used: BTreeSet<String>,
}

#[derive(Clone, Copy)]
enum Mode {
    Dark,
    Light,
}

fn number(v: &Toml) -> Option<f32> {
    match v {
        // As the program keeps it: 1e300 is no f32.
        Toml::Float(f) if (*f as f32).is_finite() => Some(*f as f32),
        _ => None,
    }
}

/// The error of what is no number where one goes.
fn no_number(k: &str, v: &Toml) -> String {
    match v {
        Toml::Float(f) => format!("`{k}` is {f:e}, no number to draw with"),
        _ => format!("`{k}` is a number with a point"),
    }
}

/// A text's size and its line's height. The line is drawn in whole pixels,
/// times the user's text size (0.5 at least): the least here is still 2.
const TEXT: (f32, f32) = (4.0, 200.0);
/// A size, a gap, a radius, a shadow; degrees too.
const MEASURE: (f32, f32) = (0.0, 1000.0);
const SHARE: (f32, f32) = (0.0, 1.0);
/// How many times the accent.
const SCALE: (f32, f32) = (0.0, 4.0);

fn within(what: &str, v: f32, (least, most): (f32, f32)) -> Result<()> {
    if (least..=most).contains(&v) { Ok(()) } else { Err(format!("{what} of {v:?}, out of {least:?} to {most:?}")) }
}

/// Whether a value can be drawn with. One that cannot stops the build, and
/// live it is refused: it would bring down whoever draws with it.
fn drawable(path: &str, v: &Value) -> Result<()> {
    let alpha = |a: Option<f32>| a.map_or(Ok(()), |a| within("an alpha", a, SHARE));
    match v {
        Value::Number(n) if path.starts_with("palette.") => within("a share", *n, SHARE),
        Value::Number(n) if path.ends_with(".opacity") => within("an opacity", *n, SHARE),
        Value::Number(n) if path.starts_with("text.") => within("a size", *n, TEXT),
        Value::Number(n) => within("a measure", *n, MEASURE),
        Value::Icon(n) => within("an icon", f32::from(*n), (1.0, 512.0)),
        Value::Numbers(n) => n.iter().try_for_each(|n| within("a measure", *n, MEASURE)),
        Value::Size(w, h) => within("a width", *w, MEASURE).and_then(|()| within("a height", *h, MEASURE)),
        Value::Style(s) => within("a size", s.size, TEXT).and_then(|()| within("a line", s.line, TEXT)),
        Value::Text(s) if s.trim().is_empty() => Err("a font without a name".into()),
        Value::Text(_) | Value::Weight(_) => Ok(()),
        Value::Color(c) => alpha(Some(c.a)),
        Value::Paint(Paint::Color { opaque, blurred }) => alpha(Some(opaque.a)).and_then(|()| alpha(Some(blurred.a))),
        Value::Paint(Paint::Over { amount, alpha: a, .. }) => within("an amount", *amount, SHARE).and_then(|()| alpha(*a)),
        Value::Paint(Paint::Accent { scale, alpha: a }) => within("an accent", *scale, SCALE).and_then(|()| alpha(*a)),
        Value::Pair(p) => drawable(path, &p.dark)
            .map_err(|e| format!("dark: {e}"))
            .and_then(|()| drawable(path, &p.light).map_err(|e| format!("light: {e}"))),
    }
}

/// Every key of `t` is one of `known`.
fn only(t: &Table, known: &[&str]) -> Result<()> {
    match t.keys().find(|k| !known.contains(&k.as_str())) {
        Some(k) => Err(format!("`{k}` means nothing here (known: {})", known.join(", "))),
        None => Ok(()),
    }
}

/// `t[k]`, a number, if it is there.
fn part(t: &Table, k: &str) -> Result<Option<f32>> {
    t.get(k).map(|v| number(v).ok_or_else(|| no_number(k, v))).transpose()
}

fn needed(t: &Table, k: &str) -> Result<f32> {
    part(t, k)?.ok_or(format!("`{k}` is missing"))
}

impl Reader {
    fn token(&mut self, out: &mut BTreeMap<String, Value>, at: &str, key: &str, value: &Toml) -> Result<()> {
        let name = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_';
        if !key.starts_with(|c: char| c.is_ascii_lowercase()) || !key.bytes().all(name) {
            return Err(format!("{at}: a name is lower case, digits and `_`"));
        }
        if let Toml::Table(inner) = value
            && !is_value(inner)
        {
            // The values before the tables of them: what is wrong with a
            // colour is said of it, not of a widget's that takes it.
            let group = |v: &Toml| v.as_table().is_some_and(|t| !is_value(t));
            for groups in [false, true] {
                for (key, value) in inner.iter().filter(|(_, v)| group(v) == groups) {
                    self.token(out, &format!("{at}.{key}"), key, value)?;
                }
            }
            return Ok(());
        }
        let read = if at.starts_with("palette.") { self.of_palette(value) } else { self.value(key, value) };
        let value = read.and_then(|v| drawable(at, &v).map(|()| v)).map_err(|e| format!("{at}: {e}"))?;
        out.insert(at.to_string(), value);
        Ok(())
    }

    fn value(&mut self, key: &str, v: &Toml) -> Result<Value> {
        if let Some(n) = number(v) {
            return Ok(Value::Number(n));
        }
        match v {
            Toml::Float(_) => Err(no_number(key, v)),
            // Whole numbers are the icons' sizes.
            Toml::Integer(n) => u16::try_from(*n).map(Value::Icon).map_err(|_| format!("{n} is no size")),
            Toml::String(s) if key.ends_with("_family") => Ok(Value::Text(s.clone())),
            Toml::String(s) if key.starts_with("weight_") => weight(s).map(Value::Weight),
            Toml::String(_) => self.color(v, None).map(Value::Color),
            Toml::Array(a) if a.len() >= 2 => {
                let n: Option<Vec<f32>> = a.iter().map(number).collect();
                n.map(Value::Numbers).ok_or("a list is of numbers with a point".into())
            }
            Toml::Table(t) if t.contains_key("dark") || t.contains_key("light") => self.pair(t, |r, v, _| r.value(key, v)),
            Toml::Table(t) if t.contains_key("w") => {
                only(t, &["w", "h"])?;
                Ok(Value::Size(needed(t, "w")?, needed(t, "h")?))
            }
            Toml::Table(t) if t.contains_key("emphasized") => text_style(t).map(Value::Style),
            Toml::Table(t) if t.contains_key("color") => self.color(v, None).map(Value::Color),
            _ => Err("no value of this shape (a size has a point: `8.0`)".into()),
        }
    }

    fn pair(&mut self, t: &Table, mut of: impl FnMut(&mut Self, &Toml, Mode) -> Result<Value>) -> Result<Value> {
        only(t, &["dark", "light"])?;
        let mut side = |k: &str, m: Mode| {
            let v = t.get(k).ok_or(format!("`{k}` is missing"))?;
            of(self, v, m).map_err(|e| format!("{k}: {e}"))
        };
        let (dark, light) = (side("dark", Mode::Dark)?, side("light", Mode::Light)?);
        if dark.ty() != light.ty() {
            return Err(format!("dark is a {} and light a {}", dark.ty(), light.ty()));
        }
        Ok(Value::Pair(Box::new(Pair { dark, light })))
    }

    /// `[palette]`: every value has its two sides, each a colour, a mix or
    /// a number.
    fn of_palette(&mut self, v: &Toml) -> Result<Value> {
        let Toml::Table(t) = v else { return Err("a colour of the palette has `dark` and `light`".into()) };
        if !t.contains_key("dark") && !t.contains_key("light") {
            return Err("a colour of the palette has `dark` and `light`".into());
        }
        self.pair(t, |r, v, mode| match number(v) {
            Some(n) => Ok(Value::Number(n)),
            None => r.paint(v, mode).map(Value::Paint),
        })
    }

    /// The value a colour of the palette has on this side, by its name.
    fn named(&self, name: &str, mode: Mode) -> Option<(&'static str, Toml)> {
        let side = match mode {
            Mode::Dark => "dark",
            Mode::Light => "light",
        };
        self.palette.get(name)?.get(side).cloned().map(|v| (side, v))
    }

    fn paint(&mut self, v: &Toml, mode: Mode) -> Result<Paint> {
        // Another's name takes it as it is, a mix or an alpha too.
        if let Toml::String(name) = v
            && !self.base.contains_key(name)
            && let Some((side, v)) = self.named(name, mode)
        {
            if let Toml::String(s) = &v
                && self.palette.contains_key(s)
            {
                return Err(format!("`{name}` is itself another colour's name"));
            }
            return self.paint(&v, mode).map_err(|e| format!("palette.{name}: {side}: {e}"));
        }
        if let Toml::Table(t) = v {
            if let Some(over) = t.get("over") {
                only(t, &["over", "with", "amount", "alpha"])?;
                let ground = match over.as_str() {
                    Some("panel") => Ground::Panel,
                    Some("pill") => Ground::Pill,
                    Some("card") => Ground::Card,
                    Some("accent") => Ground::Accent,
                    Some("white") => Ground::White,
                    _ => return Err("`over` is panel, pill, card, accent or white".into()),
                };
                let with = t.get("with").ok_or("`with` is missing")?;
                let ink = if with.as_str() == Some("accent") { Ink::Accent } else { Ink::Color(self.color(with, Some(mode))?) };
                return Ok(Paint::Over { ground, ink, amount: needed(t, "amount")?, alpha: part(t, "alpha")? });
            }
            if t.contains_key("accent") {
                only(t, &["accent", "alpha"])?;
                return Ok(Paint::Accent { scale: needed(t, "accent")?, alpha: part(t, "alpha")? });
            }
            if let Some(a) = part(t, "blurred")? {
                let mut plain = t.clone();
                plain.remove("blurred");
                let opaque = self.color(&Toml::Table(plain), Some(mode))?;
                return Ok(Paint::Color { opaque, blurred: Color { a, ..opaque } });
            }
        }
        let c = self.color(v, Some(mode))?;
        Ok(Paint::Color { opaque: c, blurred: c })
    }

    /// A colour of `[base]`, in the forms a raw one takes.
    fn raw(&self, name: &str) -> Result<Color> {
        match &self.base[name] {
            Toml::String(s) if s.starts_with('#') => hex(s),
            Toml::Array(a) => fractions(a),
            _ => Err("a raw colour is \"#RRGGBB\" or [r, g, b]".into()),
        }
    }

    /// `"#RRGGBB"`, `[r, g, b]`, `"white"`, a name of `[base]`, another
    /// colour of the palette (on the same side), or one of these with an
    /// alpha: `{ color = .., alpha = .. }`.
    fn color(&mut self, v: &Toml, mode: Option<Mode>) -> Result<Color> {
        match v {
            Toml::Array(a) => fractions(a),
            Toml::Table(t) => {
                only(t, &["color", "alpha"])?;
                let c = self.color(t.get("color").ok_or("`color` is missing")?, mode)?;
                let a = t.get("alpha").and_then(number).ok_or("`alpha` is missing, or has no point")?;
                if !(0.0..=1.0).contains(&a) {
                    return Err(format!("an alpha of {a}"));
                }
                Ok(Color { a, ..c })
            }
            Toml::String(s) if s.starts_with('#') => hex(s),
            Toml::String(s) => match (s.as_str(), mode) {
                ("white", _) => Ok(Color::new(1.0, 1.0, 1.0, 1.0)),
                ("black", _) => Ok(Color::new(0.0, 0.0, 0.0, 1.0)),
                (name, _) if self.base.contains_key(name) => {
                    self.used.insert(name.to_string());
                    self.raw(name)
                }
                (name, Some(mode)) => match self.named(name, mode) {
                    // One step only, so that none goes round in circles.
                    Some((_, Toml::String(s))) if self.palette.contains_key(&s) => Err(format!("`{name}` is itself another colour's name")),
                    // What is wrong with it is said by its own name.
                    Some((side, v @ (Toml::String(_) | Toml::Array(_)))) => {
                        self.color(&v, Some(mode)).map_err(|e| format!("palette.{name}: {side}: {e}"))
                    }
                    Some((side, _)) => Err(format!("palette.{name}: {side}: a mix or an alpha, and only a plain colour is laid over another")),
                    None => Err(format!("no plain colour is called `{name}`")),
                },
                (name, None) => Err(format!("no colour is called `{name}`")),
            },
            _ => Err("not a colour".into()),
        }
    }
}

fn hex(s: &str) -> Result<Color> {
    let h = s.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|c| c.is_ascii_hexdigit()));
    let n = h.and_then(|h| u32::from_str_radix(h, 16).ok()).ok_or(format!("{s:?} is no #RRGGBB"))?;
    let part = |shift: u32| ((n >> shift) & 0xff) as f32 / 255.0;
    Ok(Color::new(part(16), part(8), part(0), 1.0))
}

fn fractions(a: &[Toml]) -> Result<Color> {
    let n: Vec<f32> = a.iter().filter_map(number).filter(|n| (0.0..=1.0).contains(n)).collect();
    match n[..] {
        [r, g, b] if a.len() == 3 => Ok(Color::new(r, g, b, 1.0)),
        _ => Err("a colour by its parts is three numbers from 0.0 to 1.0".into()),
    }
}

fn weight(s: &str) -> Result<Weight> {
    match s {
        "regular" => Ok(Weight::Regular),
        "medium" => Ok(Weight::Medium),
        "semibold" => Ok(Weight::Semibold),
        "bold" => Ok(Weight::Bold),
        _ => Err(format!("{s:?} is no weight (regular, medium, semibold, bold)")),
    }
}

fn text_style(t: &Table) -> Result<TextStyle> {
    only(t, &["size", "line", "weight", "emphasized"])?;
    let w = |k: &str| weight(t.get(k).and_then(Toml::as_str).ok_or(format!("`{k}` is missing"))?);
    Ok(TextStyle { size: needed(t, "size")?, line: needed(t, "line")?, weight: w("weight")?, emphasized: w("emphasized")? })
}
