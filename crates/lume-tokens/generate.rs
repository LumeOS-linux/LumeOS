//! The generator: the text of `tokens.toml` in, the Rust constants out.

use std::collections::BTreeSet;
use std::fmt::Write;

use toml::{Table, Value};

type Result<T> = std::result::Result<T, String>;

/// `visual`: the set asked for (`LUME_VISUAL`), else the file's own.
pub fn generate(text: &str, visual: Option<&str>) -> Result<String> {
    let mut root: Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let own = match root.remove("visual") {
        Some(Value::String(s)) => s,
        _ => return Err("`visual` has to name the set in use".into()),
    };
    // One set for now. `nevoa` comes with `tokens::now()`.
    let visual = visual.unwrap_or(&own);
    if visual != "hoje" {
        return Err(format!("there is no set called `{visual}`"));
    }
    let base = match root.remove("base") {
        Some(Value::Table(t)) => t,
        _ => return Err("[base] is missing".into()),
    };
    let palette = match root.get("palette") {
        Some(Value::Table(t)) => t.clone(),
        _ => return Err("[palette] is missing".into()),
    };
    let mut g = Generator { base, palette, used: BTreeSet::new() };
    for name in g.base.keys() {
        g.raw(name).map_err(|e| format!("base.{name}: {e}"))?;
    }
    let mut out = String::new();
    g.table(&mut out, "", &root)?;
    if let Some(unused) = g.base.keys().find(|k| !g.used.contains(*k)) {
        return Err(format!("base.{unused}: no token takes it"));
    }
    // Of the values, not of the file: a comment changes nothing.
    let hash = out.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    writeln!(out, "/// The set and the hash of its values, as a program says which it was built with.").unwrap();
    writeln!(out, "pub const STAMP: &str = \"lume-tokens {visual} {hash:016x}\";").unwrap();
    Ok(out)
}

struct Generator {
    base: Table,
    palette: Table,
    used: BTreeSet<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Dark,
    Light,
}

impl Mode {
    fn key(self) -> &'static str {
        match self {
            Mode::Dark => "dark",
            Mode::Light => "light",
        }
    }
}

fn number(v: &Value) -> Option<f32> {
    match v {
        Value::Float(f) if f.is_finite() => Some(*f as f32),
        _ => None,
    }
}

fn keys(t: &Table) -> Vec<&str> {
    t.keys().map(String::as_str).collect()
}

/// Every key of `t` is one of `known`.
fn only(t: &Table, known: &[&str]) -> Result<()> {
    match t.keys().find(|k| !known.contains(&k.as_str())) {
        Some(k) => Err(format!("`{k}` means nothing here (known: {})", known.join(", "))),
        None => Ok(()),
    }
}

fn color(c: [f32; 4]) -> String {
    let [r, g, b, a] = c;
    format!("Color::new({r:?}, {g:?}, {b:?}, {a:?})")
}

impl Generator {
    fn table(&mut self, out: &mut String, path: &str, t: &Table) -> Result<()> {
        // `[text]` holds the styles; `[palette]`, what each colour is made of.
        let in_palette = path == "palette" || path.starts_with("palette.");
        let mut modules = Vec::new();
        for (key, value) in t {
            let at = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
            if !key.starts_with(|c: char| c.is_ascii_lowercase()) || !key.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_') {
                return Err(format!("{at}: a name is lower case, digits and `_`"));
            }
            if let Value::Table(inner) = value
                && !self.is_value(inner)
            {
                modules.push((key, inner, at));
                continue;
            }
            let (ty, rust) = if in_palette { self.palette_value(value) } else { self.value(key, value) }.map_err(|e| format!("{at}: {e}"))?;
            writeln!(out, "pub const {}: {ty} = {rust};", key.to_ascii_uppercase()).unwrap();
        }
        for (key, inner, at) in modules {
            writeln!(out, "pub mod {key} {{\nuse crate::*;").unwrap();
            self.table(out, &at, inner)?;
            writeln!(out, "}}").unwrap();
        }
        Ok(())
    }

    /// A table that is one value, not a group of them.
    fn is_value(&self, t: &Table) -> bool {
        let k = keys(t);
        k == ["dark", "light"]
            || k.iter().any(|k| matches!(*k, "dark" | "light")) && t.len() == 1
            || t.contains_key("color")
            || t.contains_key("w") && t.contains_key("h")
            || t.contains_key("emphasized")
    }

    fn value(&mut self, key: &str, v: &Value) -> Result<(String, String)> {
        let plain = |ty: &str, rust: String| Ok((ty.to_string(), rust));
        if let Some(n) = number(v) {
            return plain("f32", format!("{n:?}"));
        }
        match v {
            // Whole numbers are the icons' sizes.
            Value::Integer(n) => plain("u16", u16::try_from(*n).map_err(|_| format!("{n} is no size"))?.to_string()),
            Value::String(s) if key.ends_with("_family") => plain("&str", format!("{s:?}")),
            Value::String(s) if key.starts_with("weight_") => plain("Weight", weight(s)?),
            Value::String(_) => plain("Color", color(self.color(v, None)?)),
            Value::Array(a) if a.len() >= 2 => {
                let n: Vec<f32> = a.iter().map(number).collect::<Option<_>>().ok_or("a list is of numbers with a point")?;
                plain(&format!("[f32; {}]", n.len()), format!("{n:?}"))
            }
            Value::Table(t) if t.contains_key("dark") || t.contains_key("light") => {
                let (ty, dark, light) = self.pair(t, |g, v, _| g.value(key, v))?;
                plain(&format!("Pair<{ty}>"), format!("Pair {{ dark: {dark}, light: {light} }}"))
            }
            Value::Table(t) if t.contains_key("w") => {
                only(t, &["w", "h"])?;
                let side = |k| t.get(k).and_then(number).ok_or("`w` and `h` are numbers with a point");
                plain("(f32, f32)", format!("({:?}, {:?})", side("w")?, side("h")?))
            }
            Value::Table(t) if t.contains_key("emphasized") => plain("TextStyle", text_style(t)?),
            Value::Table(t) if t.contains_key("color") => plain("Color", color(self.color(v, None)?)),
            _ => Err("no value of this shape (a size has a point: `8.0`)".into()),
        }
    }

    fn pair(&mut self, t: &Table, mut of: impl FnMut(&mut Self, &Value, Mode) -> Result<(String, String)>) -> Result<(String, String, String)> {
        only(t, &["dark", "light"])?;
        let mut side = |m: Mode| {
            let v = t.get(m.key()).ok_or(format!("`{}` is missing", m.key()))?;
            of(self, v, m).map_err(|e| format!("{}: {e}", m.key()))
        };
        let ((ty, dark), (other, light)) = (side(Mode::Dark)?, side(Mode::Light)?);
        if ty != other {
            return Err(format!("dark is a {ty} and light a {other}"));
        }
        Ok((ty, dark, light))
    }

    /// `[palette]`: every value has its two sides, each a colour, a mix or
    /// a number.
    fn palette_value(&mut self, v: &Value) -> Result<(String, String)> {
        let Value::Table(t) = v else { return Err("a colour of the palette has `dark` and `light`".into()) };
        let (ty, dark, light) = self.pair(t, |g, v, mode| match number(v) {
            Some(n) => Ok(("f32".into(), format!("{n:?}"))),
            None => Ok(("Paint".into(), g.paint(v, mode)?)),
        })?;
        Ok((format!("Pair<{ty}>"), format!("Pair {{ dark: {dark}, light: {light} }}")))
    }

    fn paint(&mut self, v: &Value, mode: Mode) -> Result<String> {
        let part = |t: &Table, k: &str| match t.get(k) {
            None => Ok(None),
            Some(v) => match number(v) {
                Some(n) => Ok(Some(n)),
                None => Err(format!("`{k}` is a number with a point")),
            },
        };
        let alpha = |t: &Table| Ok::<_, String>(part(t, "alpha")?.map_or("None".to_string(), |a| format!("Some({a:?})")));
        if let Value::Table(t) = v {
            if let Some(over) = t.get("over") {
                only(t, &["over", "with", "amount", "alpha"])?;
                let ground = match over.as_str() {
                    Some("panel") => "Panel",
                    Some("pill") => "Pill",
                    Some("card") => "Card",
                    Some("accent") => "Accent",
                    Some("white") => "White",
                    _ => return Err("`over` is panel, pill, card, accent or white".into()),
                };
                let with = t.get("with").ok_or("`with` is missing")?;
                let ink = if with.as_str() == Some("accent") {
                    "Ink::Accent".to_string()
                } else {
                    format!("Ink::Color({})", color(self.color(with, Some(mode))?))
                };
                let amount = part(t, "amount")?.ok_or("`amount` is missing")?;
                return Ok(format!("Paint::Over {{ ground: Ground::{ground}, ink: {ink}, amount: {amount:?}, alpha: {} }}", alpha(t)?));
            }
            if t.contains_key("accent") {
                only(t, &["accent", "alpha"])?;
                let scale = part(t, "accent")?.ok_or("`accent` is missing")?;
                return Ok(format!("Paint::Accent {{ scale: {scale:?}, alpha: {} }}", alpha(t)?));
            }
            if let Some(blurred) = part(t, "blurred")? {
                let mut plain = t.clone();
                plain.remove("blurred");
                let c = self.color(&Value::Table(plain), Some(mode))?;
                return Ok(format!("Paint::Color {{ opaque: {}, blurred: {} }}", color(c), color([c[0], c[1], c[2], blurred])));
            }
        }
        let c = color(self.color(v, Some(mode))?);
        Ok(format!("Paint::Color {{ opaque: {c}, blurred: {c} }}"))
    }

    /// A colour of `[base]`, in the forms a raw one takes.
    fn raw(&self, name: &str) -> Result<[f32; 4]> {
        match &self.base[name] {
            Value::String(s) if s.starts_with('#') => hex(s),
            Value::Array(a) => fractions(a),
            _ => Err("a raw colour is \"#RRGGBB\" or [r, g, b]".into()),
        }
    }

    /// `"#RRGGBB"`, `[r, g, b]`, `"white"`, a name of `[base]`, another
    /// colour of the palette (on the same side), or one of these with an
    /// alpha: `{ color = .., alpha = .. }`.
    fn color(&mut self, v: &Value, mode: Option<Mode>) -> Result<[f32; 4]> {
        match v {
            Value::Array(a) => fractions(a),
            Value::Table(t) => {
                only(t, &["color", "alpha"])?;
                let c = self.color(t.get("color").ok_or("`color` is missing")?, mode)?;
                let a = t.get("alpha").and_then(number).ok_or("`alpha` is missing, or has no point")?;
                if !(0.0..=1.0).contains(&a) {
                    return Err(format!("an alpha of {a}"));
                }
                Ok([c[0], c[1], c[2], a])
            }
            Value::String(s) if s.starts_with('#') => hex(s),
            Value::String(s) => match (s.as_str(), mode) {
                ("white", _) => Ok([1.0; 4]),
                ("black", _) => Ok([0.0, 0.0, 0.0, 1.0]),
                (name, _) if self.base.contains_key(name) => {
                    self.used.insert(name.to_string());
                    self.raw(name)
                }
                (name, Some(mode)) => {
                    let of = self.palette.get(name).and_then(|v| v.get(mode.key())).cloned();
                    match of {
                        // One step only, so that none goes round in circles.
                        Some(Value::String(s)) if self.palette.contains_key(&s) => Err(format!("`{name}` is itself another colour's name")),
                        Some(v @ (Value::String(_) | Value::Array(_))) => self.color(&v, Some(mode)),
                        _ => Err(format!("no plain colour is called `{name}`")),
                    }
                }
                (name, None) => Err(format!("no colour is called `{name}`")),
            },
            _ => Err("not a colour".into()),
        }
    }
}

fn hex(s: &str) -> Result<[f32; 4]> {
    let h = s.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|c| c.is_ascii_hexdigit()));
    let n = h.and_then(|h| u32::from_str_radix(h, 16).ok()).ok_or(format!("{s:?} is no #RRGGBB"))?;
    let part = |shift: u32| ((n >> shift) & 0xff) as f32 / 255.0;
    Ok([part(16), part(8), part(0), 1.0])
}

fn fractions(a: &[Value]) -> Result<[f32; 4]> {
    let n: Vec<f32> = a.iter().filter_map(number).filter(|n| (0.0..=1.0).contains(n)).collect();
    match n[..] {
        [r, g, b] if a.len() == 3 => Ok([r, g, b, 1.0]),
        _ => Err("a colour by its parts is three numbers from 0.0 to 1.0".into()),
    }
}

fn weight(s: &str) -> Result<String> {
    Ok(format!(
        "Weight::{}",
        match s {
            "regular" => "Regular",
            "medium" => "Medium",
            "semibold" => "Semibold",
            "bold" => "Bold",
            _ => return Err(format!("{s:?} is no weight (regular, medium, semibold, bold)")),
        }
    ))
}

fn text_style(t: &Table) -> Result<String> {
    only(t, &["size", "line", "weight", "emphasized"])?;
    let n = |k: &str| t.get(k).and_then(number).ok_or(format!("`{k}` is missing, or has no point"));
    let w = |k: &str| weight(t.get(k).and_then(Value::as_str).ok_or(format!("`{k}` is missing"))?);
    Ok(format!(
        "TextStyle {{ size: {:?}, line: {:?}, weight: {}, emphasized: {} }}",
        n("size")?,
        n("line")?,
        w("weight")?,
        w("emphasized")?
    ))
}
